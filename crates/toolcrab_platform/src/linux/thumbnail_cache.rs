//! The read side of the freedesktop Thumbnail Managing Standard: which file of the shared
//! thumbnail cache (filled by file managers' thumbnailers) holds a file's thumbnail and whether
//! it is still valid. Nothing is generated: a file without a valid cached thumbnail has none.
//! Plain Rust, so it builds and is tested on every OS.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

/// The size folders and the largest side of their thumbnails in pixels, smallest first.
pub const SIZES: [(&str, u32); 4] = [
    ("normal", 128),
    ("large", 256),
    ("x-large", 512),
    ("xx-large", 1024),
];

/// The largest cache file read; a real thumbnail is far smaller.
pub const MAX_THUMBNAIL_BYTES: u64 = 8 * 1024 * 1024;

/// The bytes GLib's `g_filename_to_uri` leaves unescaped besides ASCII letters and digits.
const GLIB_PATH_KEPT: &[u8] = b"!$&'()*+,-./:=@_~";

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The cached PNG of `path` that fits `pixels` best (see [`size_dirs_for`]), as its bytes;
/// `env` reads the environment.
pub fn lookup(path: &Path, pixels: u32, env: impl Fn(&str) -> Option<String>) -> Result<Vec<u8>> {
    let uri = thumbnail_uri(path)
        .with_context(|| format!("{} is not an absolute path", path.display()))?;
    let mtime = mtime_secs(std::fs::metadata(path)?.modified()?);
    let root = cache_root(env).context("HOME is not set to an absolute path")?;
    cached_thumbnail(&root, &uri, mtime, pixels, |file| {
        read_capped(file, MAX_THUMBNAIL_BYTES)
    })
    .with_context(|| format!("no cached thumbnail of {uri}"))
}

/// `$XDG_CACHE_HOME/thumbnails`, else `~/.cache/thumbnails`.
pub fn cache_root(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    crate::dirs::absolute(&env, "XDG_CACHE_HOME")
        .or_else(|| crate::dirs::absolute(&env, "HOME").map(|home| home.join(".cache")))
        .map(|cache| cache.join("thumbnails"))
}

/// The URI GLib gives an absolute `path`, the key thumbnailers file its thumbnail under;
/// `None` for a relative path.
pub fn thumbnail_uri(path: &Path) -> Option<String> {
    path.is_absolute().then(|| {
        let bytes = super::selection::path_bytes(path);
        format!(
            "file://{}",
            super::selection::percent_encode_keeping(&bytes, GLIB_PATH_KEPT)
        )
    })
}

/// The cache file name of `uri`: its MD5 in lower-case hex, then `.png`.
pub fn cache_name(uri: &str) -> String {
    let hex: String = md5(uri.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hex}.png")
}

/// The size folders to look in for a `pixels` wide preview: those at least that large,
/// smallest first, then the smaller ones, largest first.
pub fn size_dirs_for(pixels: u32) -> Vec<&'static str> {
    let (above, below): (Vec<_>, Vec<_>) = SIZES.iter().partition(|(_, size)| *size >= pixels);
    above
        .iter()
        .chain(below.iter().rev())
        .map(|(dir, _)| *dir)
        .collect()
}

/// The keyword / value pairs of the `tEXt` chunks of a PNG, Latin-1 decoded; `None` when
/// `bytes` is no whole PNG (bad signature, a chunk past the end, no `IEND`).
pub fn png_text(bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let mut rest = bytes.strip_prefix(&PNG_SIGNATURE)?;
    let mut texts = Vec::new();
    loop {
        let (header, after) = rest.split_at_checked(8)?;
        let length = usize::try_from(u32::from_be_bytes(header[..4].try_into().ok()?)).ok()?;
        let (data, after) = after.split_at_checked(length)?;
        let (_crc, after) = after.split_at_checked(4)?;
        match &header[4..] {
            b"IEND" => return Some(texts),
            b"tEXt" => {
                if let Some(nul) = data.iter().position(|&byte| byte == 0) {
                    texts.push((latin1(&data[..nul]), latin1(&data[nul + 1..])));
                }
            }
            _ => {}
        }
        rest = after;
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// Whether a thumbnail's `texts` say it is of `uri` as last modified at `mtime` (whole seconds).
pub fn valid(texts: &[(String, String)], uri: &str, mtime: i64) -> bool {
    let value = |key: &str| {
        texts
            .iter()
            .find(|(keyword, _)| keyword == key)
            .map(|(_, value)| value.as_str())
    };
    value("Thumb::URI") == Some(uri)
        && value("Thumb::MTime").and_then(|value| value.parse::<i64>().ok()) == Some(mtime)
}

/// The first valid thumbnail of `uri` under the cache `root`, in [`size_dirs_for`] order;
/// `read` gives a cache file's bytes.
pub fn cached_thumbnail(
    root: &Path,
    uri: &str,
    mtime: i64,
    pixels: u32,
    mut read: impl FnMut(&Path) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let name = cache_name(uri);
    size_dirs_for(pixels).into_iter().find_map(|dir| {
        let bytes = read(&root.join(dir).join(&name))?;
        png_text(&bytes)
            .is_some_and(|texts| valid(&texts, uri, mtime))
            .then_some(bytes)
    })
}

/// The bytes of `path`; `None` when it cannot be read or is larger than `max`.
pub fn read_capped(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// `time` in whole seconds since the epoch, rounded down like `st_mtime`.
pub fn mtime_secs(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => {
            let before = before.duration();
            -(before.as_secs() as i64) - i64::from(before.subsec_nanos() > 0)
        }
    }
}

/// RFC 1321 MD5 of `bytes`.
pub fn md5(bytes: &[u8]) -> [u8; 16] {
    const SHIFTS: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    let constants: [u32; 64] =
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32);
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(bytes.len() as u64).wrapping_mul(8).to_le_bytes());

    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in message.as_chunks::<64>().0 {
        let quads = block.as_chunks::<4>().0;
        let words: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(quads[i]));
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f
                .wrapping_add(a)
                .wrapping_add(constants[i])
                .wrapping_add(words[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(SHIFTS[i / 16 * 4 + i % 4]));
        }
        for (word, add) in state.iter_mut().zip([a, b, c, d]) {
            *word = word.wrapping_add(add);
        }
    }
    std::array::from_fn(|i| state[i / 4].to_le_bytes()[i % 4])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn hex(digest: [u8; 16]) -> String {
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn md5_matches_the_rfc_1321_vectors() {
        for (input, digest) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(hex(md5(input.as_bytes())), digest, "{input:?}");
        }
    }

    #[test]
    fn md5_pads_right_at_the_block_boundaries() {
        // 55 bytes fit the length in one block, 56 need a second; 64 fill a block exactly.
        for (length, digest) in [
            (55, "ef1772b6dff9a122358552954ad0df65"),
            (56, "3b0c8ac703f828b04c6c197006d17218"),
            (57, "652b906d60af96844ebd21b674f35e93"),
            (63, "b06521f39153d618550606be297466d5"),
            (64, "014842d480b571495a4a0363793f7367"),
            (65, "c743a45e0d2e6a95cb859adae0248435"),
            (119, "8a7bd0732ed6a28ce75f6dabc90e1613"),
            (120, "5f61c0ccad4cac44c75ff505e1f1e537"),
            (128, "e510683b3f5ffe4093d021808bc6ff70"),
            (1_000_000, "7707d6ae4e027c70eea2a935c2296f21"),
        ] {
            assert_eq!(hex(md5(&vec![b'a'; length])), digest, "{length} bytes");
        }
        let every_byte: Vec<u8> = (0..=255).collect();
        assert_eq!(hex(md5(&every_byte)), "e2c865db4162bed963bfaa9ef6ac18f0");
    }

    #[test]
    fn the_cache_name_is_the_lower_case_md5_of_the_uri() {
        assert_eq!(
            cache_name("file:///tmp/x/a%20b.png"),
            "7bcfa33c49db5386dcece8dee1fd23b6.png"
        );
        assert_eq!(cache_name(""), "d41d8cd98f00b204e9800998ecf8427e.png");
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn the_uri_is_escaped_as_glib_escapes_a_path() {
        let uri = |path: &str| thumbnail_uri(Path::new(path));
        assert_eq!(uri("/tmp/x/a b.png").unwrap(), "file:///tmp/x/a%20b.png");
        assert_eq!(
            uri("/data/50% #1.txt").unwrap(),
            "file:///data/50%25%20%231.txt"
        );
        assert_eq!(uri("/data/café.jpg").unwrap(), "file:///data/caf%C3%A9.jpg");
        assert_eq!(
            uri("/data/a!$&'()*+,-.:=@_~b").unwrap(),
            "file:///data/a!$&'()*+,-.:=@_~b",
            "GLib keeps these in a path"
        );
        assert_eq!(
            uri("/data/\"<>?;[\\]^`{|}").unwrap(),
            "file:///data/%22%3C%3E%3F%3B%5B%5C%5D%5E%60%7B%7C%7D"
        );
        assert_eq!(uri("/").unwrap(), "file:///");
        assert_eq!(uri("relative/a.png"), None);
        assert_eq!(uri(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_name_that_is_not_utf8_is_escaped_byte_by_byte() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/data/caf\xE9\x7F"));
        assert_eq!(thumbnail_uri(path).unwrap(), "file:///data/caf%E9%7F");
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn the_cache_root_follows_xdg_and_ignores_relative_values() {
        let root = |vars: &[(&str, &str)]| {
            cache_root(|name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        assert_eq!(
            root(&[("XDG_CACHE_HOME", "/data/cache"), ("HOME", "/data/h")]),
            Some(PathBuf::from("/data/cache/thumbnails"))
        );
        assert_eq!(
            root(&[("HOME", "/data/h")]),
            Some(PathBuf::from("/data/h/.cache/thumbnails"))
        );
        assert_eq!(
            root(&[("XDG_CACHE_HOME", "cache"), ("HOME", "/data/h")]),
            Some(PathBuf::from("/data/h/.cache/thumbnails")),
            "relative"
        );
        assert_eq!(
            root(&[("XDG_CACHE_HOME", ""), ("HOME", "/data/h")]),
            Some(PathBuf::from("/data/h/.cache/thumbnails")),
            "empty"
        );
        assert_eq!(root(&[("HOME", "h")]), None);
        assert_eq!(root(&[]), None);
    }

    #[test]
    fn sizes_at_least_as_large_come_first_then_smaller_ones_largest_first() {
        let all_up = vec!["normal", "large", "x-large", "xx-large"];
        assert_eq!(size_dirs_for(0), all_up);
        assert_eq!(size_dirs_for(1), all_up);
        assert_eq!(size_dirs_for(128), all_up, "exactly normal");
        assert_eq!(
            size_dirs_for(129),
            vec!["large", "x-large", "xx-large", "normal"]
        );
        assert_eq!(
            size_dirs_for(512),
            vec!["x-large", "xx-large", "large", "normal"]
        );
        assert_eq!(
            size_dirs_for(840),
            vec!["xx-large", "x-large", "large", "normal"],
            "the island's card"
        );
        assert_eq!(
            size_dirs_for(1024),
            vec!["xx-large", "x-large", "large", "normal"]
        );
        assert_eq!(
            size_dirs_for(1025),
            vec!["xx-large", "x-large", "large", "normal"]
        );
        assert_eq!(
            size_dirs_for(u32::MAX),
            vec!["xx-large", "x-large", "large", "normal"]
        );
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(data);
        bytes.extend_from_slice(&[0; 4]);
        bytes
    }

    fn png(chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        chunks
            .iter()
            .for_each(|chunk| bytes.extend_from_slice(chunk));
        bytes
    }

    fn text(key: &str, value: &[u8]) -> Vec<u8> {
        let mut data = key.as_bytes().to_vec();
        data.push(0);
        data.extend_from_slice(value);
        chunk(b"tEXt", &data)
    }

    fn thumbnail(uri: &str, mtime: &str) -> Vec<u8> {
        png(&[
            chunk(b"IHDR", &[0; 13]),
            text("Thumb::URI", uri.as_bytes()),
            text("Thumb::MTime", mtime.as_bytes()),
            chunk(b"IDAT", &[1, 2, 3]),
            chunk(b"IEND", &[]),
        ])
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn png_text_reads_every_text_chunk_before_and_after_the_image_data() {
        let bytes = png(&[
            chunk(b"IHDR", &[0; 13]),
            text("Thumb::URI", b"file:///a"),
            chunk(b"IDAT", &[9; 40]),
            text("Thumb::MTime", b"12"),
            chunk(b"IEND", &[]),
        ]);
        assert_eq!(
            png_text(&bytes),
            Some(pairs(&[
                ("Thumb::URI", "file:///a"),
                ("Thumb::MTime", "12")
            ]))
        );
        assert_eq!(
            png_text(&png(&[chunk(b"IEND", &[])])),
            Some(Vec::new()),
            "no text"
        );
        assert_eq!(
            png_text(&png(&[text("k", b""), chunk(b"IEND", &[])])),
            Some(pairs(&[("k", "")])),
            "an empty value"
        );
        assert_eq!(
            png_text(&png(&[text("k", b"caf\xE9"), chunk(b"IEND", &[])])),
            Some(pairs(&[("k", "café")])),
            "Latin-1, not UTF-8"
        );
        assert_eq!(
            png_text(&png(&[text("k", "é".as_bytes()), chunk(b"IEND", &[])])),
            Some(pairs(&[("k", "Ã©")]))
        );
    }

    #[test]
    fn png_text_skips_text_chunks_without_a_keyword_separator() {
        let bytes = png(&[
            chunk(b"tEXt", &[]),
            chunk(b"tEXt", b"no separator"),
            text("Thumb::MTime", b"5"),
            chunk(b"IEND", &[]),
        ]);
        assert_eq!(png_text(&bytes), Some(pairs(&[("Thumb::MTime", "5")])));
    }

    #[test]
    fn png_text_refuses_what_is_no_whole_png() {
        let whole = thumbnail("file:///a", "1");
        assert!(png_text(&whole).is_some());
        assert_eq!(png_text(&[]), None);
        assert_eq!(png_text(&PNG_SIGNATURE[..7]), None, "a cut signature");
        assert_eq!(png_text(&PNG_SIGNATURE), None, "the signature alone");
        let mut wrong = whole.clone();
        wrong[1] = b'J';
        assert_eq!(png_text(&wrong), None, "a bad signature");
        for cut in [9, 15, 16, 20, whole.len() - 4, whole.len() - 1] {
            assert_eq!(png_text(&whole[..cut]), None, "cut at {cut}");
        }
        let mut past_the_end = png(&[chunk(b"tEXt", b"k\0v")]);
        past_the_end[8..12].copy_from_slice(&1000u32.to_be_bytes());
        past_the_end.extend(chunk(b"IEND", &[]));
        assert_eq!(png_text(&past_the_end), None, "a length past the end");
        let mut huge = png(&[chunk(b"IEND", &[])]);
        huge[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(png_text(&huge), None, "the largest length");
        assert_eq!(
            png_text(&png(&[text("Thumb::URI", b"file:///a")])),
            None,
            "no IEND"
        );
    }

    #[test]
    fn a_thumbnail_is_valid_only_for_its_uri_and_mtime() {
        let texts = pairs(&[("Thumb::URI", "file:///a"), ("Thumb::MTime", "1700000000")]);
        assert!(valid(&texts, "file:///a", 1_700_000_000));
        assert!(!valid(&texts, "file:///a", 1_700_000_001), "modified since");
        assert!(!valid(&texts, "file:///a", 1_699_999_999));
        assert!(!valid(&texts, "file:///b", 1_700_000_000), "another file");
        assert!(!valid(&texts, "file:///A", 1_700_000_000), "case matters");
        let no_mtime = pairs(&[("Thumb::URI", "file:///a")]);
        assert!(!valid(&no_mtime, "file:///a", 0));
        let no_uri = pairs(&[("Thumb::MTime", "0")]);
        assert!(!valid(&no_uri, "file:///a", 0));
        for bad in ["", "1.5", "x", "1700000000 ", "99999999999999999999"] {
            let texts = pairs(&[("Thumb::URI", "file:///a"), ("Thumb::MTime", bad)]);
            assert!(!valid(&texts, "file:///a", 1_700_000_000), "{bad:?}");
        }
        let negative = pairs(&[("Thumb::URI", "file:///a"), ("Thumb::MTime", "-3")]);
        assert!(valid(&negative, "file:///a", -3), "before the epoch");
        assert!(!valid(&[], "file:///a", 0));
    }

    #[test]
    fn the_best_fitting_valid_size_is_chosen() {
        let uri = "file:///data/a.png";
        let name = cache_name(uri);
        let root = Path::new("/data/cache");
        let lookup = |pixels: u32, files: &[(&str, Vec<u8>)]| {
            let mut asked = Vec::new();
            let found = cached_thumbnail(root, uri, 7, pixels, |file| {
                asked.push(file.to_path_buf());
                files
                    .iter()
                    .find(|(dir, _)| root.join(dir).join(&name) == file)
                    .map(|(_, bytes)| bytes.clone())
            });
            (found, asked.len())
        };
        let good = thumbnail(uri, "7");
        let stale = thumbnail(uri, "6");
        assert_eq!(
            lookup(840, &[("large", good.clone()), ("xx-large", good.clone())]),
            (Some(good.clone()), 1)
        );
        assert_eq!(
            lookup(
                840,
                &[("normal", good.clone()), ("xx-large", stale.clone())]
            ),
            (Some(good.clone()), 4),
            "a stale large one is passed over for a smaller valid one"
        );
        assert_eq!(
            lookup(200, &[("normal", good.clone()), ("xx-large", good.clone())]),
            (Some(good.clone()), 3),
            "the next larger one beats a smaller one"
        );
        assert_eq!(
            lookup(840, &[("x-large", b"not a png".to_vec())]),
            (None, 4)
        );
        assert_eq!(lookup(840, &[]), (None, 4));
    }

    #[test]
    fn a_read_is_capped_at_its_limit() {
        let dir = temp_dir("cap");
        let file = dir.join("ten");
        std::fs::write(&file, [7; 10]).unwrap();
        assert_eq!(read_capped(&file, 10), Some(vec![7; 10]), "at the limit");
        assert_eq!(read_capped(&file, 11), Some(vec![7; 10]));
        assert_eq!(read_capped(&file, 9), None, "one byte over");
        assert_eq!(read_capped(&file, 0), None);
        assert_eq!(read_capped(&dir.join("gone"), 10), None);
        std::fs::write(&file, []).unwrap();
        assert_eq!(read_capped(&file, 0), Some(Vec::new()), "empty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mtime_rounds_down_to_whole_seconds() {
        let at = |secs: u64, nanos: u32| UNIX_EPOCH + Duration::new(secs, nanos);
        assert_eq!(mtime_secs(UNIX_EPOCH), 0);
        assert_eq!(mtime_secs(at(1_700_000_000, 999_999_999)), 1_700_000_000);
        assert_eq!(mtime_secs(at(1, 0)), 1);
        assert_eq!(mtime_secs(UNIX_EPOCH - Duration::new(1, 0)), -1);
        // 100 ns: the finest step of a Windows `SystemTime`.
        assert_eq!(mtime_secs(UNIX_EPOCH - Duration::new(1, 100)), -2);
        assert_eq!(mtime_secs(UNIX_EPOCH - Duration::new(0, 100)), -1);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "toolcrab-test-{}-thumbnail-cache-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_fake_cache_on_disk_gives_only_valid_thumbnails() {
        let dir = temp_dir("disk");
        let files = dir.join("files");
        let cache = dir.join("cache");
        std::fs::create_dir_all(&files).unwrap();
        for size in SIZES.map(|(dir, _)| dir).iter().chain(&["fail/gnome"]) {
            std::fs::create_dir_all(cache.join("thumbnails").join(size)).unwrap();
        }
        let env = |name: &str| (name == "XDG_CACHE_HOME").then(|| cache.display().to_string());
        let put = |size: &str, file: &Path, thumbnail: &[u8]| {
            let uri = thumbnail_uri(file).unwrap();
            let target = cache.join("thumbnails").join(size).join(cache_name(&uri));
            std::fs::write(target, thumbnail).unwrap();
        };
        let mtime = |file: &Path| mtime_secs(std::fs::metadata(file).unwrap().modified().unwrap());

        let names = [
            "right one.png",
            "café #1 100%.jpg",
            "stale.pdf",
            "wrong uri.txt",
            "small.png",
        ];
        let paths: Vec<PathBuf> = names.iter().map(|name| files.join(name)).collect();
        for path in &paths {
            std::fs::write(path, b"content").unwrap();
        }
        let [right, non_ascii, stale, wrong_uri, small] = &paths[..] else {
            unreachable!()
        };
        for file in [right, non_ascii] {
            let good = thumbnail(&thumbnail_uri(file).unwrap(), &mtime(file).to_string());
            put("xx-large", file, &good);
            assert_eq!(lookup(file, 840, env).unwrap(), good, "{}", file.display());
        }
        put(
            "xx-large",
            stale,
            &thumbnail(
                &thumbnail_uri(stale).unwrap(),
                &(mtime(stale) - 1).to_string(),
            ),
        );
        assert!(lookup(stale, 840, env).is_err(), "modified since");
        put(
            "xx-large",
            wrong_uri,
            &thumbnail("file:///data/other.txt", &mtime(wrong_uri).to_string()),
        );
        assert!(lookup(wrong_uri, 840, env).is_err());
        let small_one = thumbnail(&thumbnail_uri(small).unwrap(), &mtime(small).to_string());
        put("normal", small, &small_one);
        assert_eq!(
            lookup(small, 840, env).unwrap(),
            small_one,
            "only a smaller size"
        );

        let failed = files.join("failed.png");
        std::fs::write(&failed, b"x").unwrap();
        let uri = thumbnail_uri(&failed).unwrap();
        std::fs::write(
            cache.join("thumbnails/fail/gnome").join(cache_name(&uri)),
            thumbnail(&uri, &mtime(&failed).to_string()),
        )
        .unwrap();
        assert!(lookup(&failed, 840, env).is_err(), "fail/ is not a size");

        std::fs::remove_file(right).unwrap();
        assert!(lookup(right, 840, env).is_err(), "the file is gone");
        assert!(
            lookup(Path::new("files/small.png"), 840, env).is_err(),
            "relative"
        );
        assert!(lookup(small, 840, |_| None).is_err(), "no cache folder");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
