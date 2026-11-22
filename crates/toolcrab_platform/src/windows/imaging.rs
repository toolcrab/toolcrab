//! Image conversion through WIC (Windows Imaging Component), which ships with Windows: any image
//! it reads (a BMP of a clipboard DIB) to PNG, PNG to pixels for the DIBs a clipboard write adds,
//! and pixels (an app's icon) to PNG. COM is initialised for each call and released after it.

use ::windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use ::windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICBitmapFrameEncode, IWICBitmapSource, IWICFormatConverter, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use ::windows::Win32::System::Com::StructuredStorage::IPropertyBag2;
use ::windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IStream, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use ::windows::Win32::UI::Shell::SHCreateMemStream;
use anyhow::{Context, Result, ensure};

use super::formats::{Bgra, MAX_PIXEL_BYTES};

/// `image` (any format WIC reads) as PNG bytes.
pub(crate) fn png(image: &[u8]) -> Result<Vec<u8>> {
    let _com = Com::init()?;
    let factory = factory()?;
    let source = decode(&factory, image)?;
    let (width, height) = size(&source)?;
    // `image` outlives `source`, which reads from it.
    encode(&factory, &source, width, height)
}

/// `image` as PNG bytes.
pub(crate) fn png_of_pixels(image: &Bgra) -> Result<Vec<u8>> {
    let stride = image
        .width
        .checked_mul(4)
        .context("the image is too wide")?;
    ensure!(
        image.width > 0
            && image.height > 0
            && (stride as usize).checked_mul(image.height as usize) == Some(image.pixels.len()),
        "the pixels do not fill the image"
    );
    let _com = Com::init()?;
    let factory = factory()?;
    // SAFETY: the buffer holds `height` rows of `stride` bytes; WIC copies it.
    let bitmap = unsafe {
        factory.CreateBitmapFromMemory(
            image.width,
            image.height,
            &GUID_WICPixelFormat32bppBGRA,
            stride,
            &image.pixels,
        )
    }
    .context("copying the pixels")?;
    encode(&factory, &bitmap, image.width, image.height)
}

/// `source` (32-bit BGRA, `width` by `height`) as PNG bytes.
fn encode(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    // SAFETY: no initial content; the stream is released when dropped.
    let stream = unsafe { SHCreateMemStream(None) }.context("creating a memory stream")?;
    // SAFETY: COM calls on live interfaces.
    unsafe {
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut options: Option<IPropertyBag2> = None;
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.context("the PNG encoder gave no frame")?;
        frame.Initialize(options.as_ref())?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(source, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    read_all(&stream)
}

/// The pixels of `png`.
pub(crate) fn bgra(png: &[u8]) -> Result<Bgra> {
    let _com = Com::init()?;
    let factory = factory()?;
    let source = decode(&factory, png)?;
    let (width, height) = size(&source)?;
    let stride = width.checked_mul(4).context("the image is too wide")?;
    let len = (stride as usize)
        .checked_mul(height as usize)
        .filter(|&len| len <= MAX_PIXEL_BYTES)
        .context("the image is too large")?;
    let mut pixels = vec![0; len];
    // SAFETY: `pixels` holds `height` rows of `stride` bytes; `png` outlives `source`.
    unsafe { source.CopyPixels(std::ptr::null(), stride, &mut pixels) }?;
    Ok(Bgra {
        width,
        height,
        pixels,
    })
}

/// COM on this thread for one call: released when dropped if this call initialised it.
pub(super) struct Com(bool);

impl Com {
    pub(super) fn init() -> Result<Self> {
        // SAFETY: no reserved pointer; a success is balanced by `CoUninitialize` in `drop`.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // The thread is already in a single-threaded apartment (a UI thread), which WIC serves too.
        if result == RPC_E_CHANGED_MODE {
            return Ok(Com(false));
        }
        result.ok().context("initialising COM")?;
        Ok(Com(true))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful `CoInitializeEx` of `init` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn factory() -> Result<IWICImagingFactory> {
    // SAFETY: COM is initialised on this thread.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .context("creating the WIC factory")
}

/// The first frame of `image` as 32-bit BGRA; it reads from `image` while it is used.
fn decode(factory: &IWICImagingFactory, image: &[u8]) -> Result<IWICFormatConverter> {
    // SAFETY: COM calls on live interfaces; the caller keeps `image` alive past the converter.
    unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(image)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        Ok(converter)
    }
}

fn size(source: &IWICFormatConverter) -> Result<(u32, u32)> {
    let (mut width, mut height) = (0u32, 0u32);
    // SAFETY: both pointers are to live locals.
    unsafe { source.GetSize(&mut width, &mut height) }?;
    ensure!(width > 0 && height > 0, "the image is empty");
    Ok((width, height))
}

fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    let mut end = 0u64;
    // SAFETY: the position pointer is to a live local.
    unsafe { stream.Seek(0, STREAM_SEEK_END, Some(&raw mut end)) }?;
    // SAFETY: no position wanted back.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }?;
    let len = u32::try_from(end).context("the PNG is too large")?;
    let mut bytes = vec![0u8; len as usize];
    let mut read = 0u32;
    // SAFETY: `bytes` holds `len` bytes; the count pointer is to a live local.
    unsafe { stream.Read(bytes.as_mut_ptr().cast(), len, Some(&raw mut read)) }.ok()?;
    bytes.truncate(read as usize);
    Ok(bytes)
}
