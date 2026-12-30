# 0005. Clipboard formats: what is offered, what is read, what stays secret

- Status: Accepted
- Date: 2026-12-28

## Context

The macOS pasteboard and the Windows clipboard hold one copy in several formats. Some are added by
the system and mislead, and a copied password needs a marker so that clipboard managers skip it.
On Windows only one process at a time can have the clipboard open.

## Decision

**Secrets**

- On macOS a secret gets the type `org.nspasteboard.ConcealedType` with empty data. The spec
  leaves the data open; empty data is what its examples write.
- On Windows the markers are written before the content, so a write that fails part-way never
  leaves the secret unmarked.

**Reading**

- On macOS the types of every pasteboard item are read, not only those of the pasteboard: a file
  URL may sit on any item and the icon on another.
- On Windows the DIB formats are ignored next to text when there is no PNG. Windows makes DIBs
  from any `CF_BITMAP`, such as the picture a spreadsheet adds to copied cells, and the cells must
  be kept as text.
- A 32-bit DIB whose alpha bytes are all 0 is made opaque. GDI captures and system-made
  `CF_DIBV5` blocks carry alpha 0 on opaque pixels.
- `image_png` closes the Windows clipboard before it converts the image. Converting can take a
  while, and other apps need the clipboard meanwhile.

## Consequences

- A real picture copied together with text and without a PNG is read as text on Windows.
- A 32-bit picture that is fully transparent on purpose comes out opaque.
- A new format in `offer` goes after the markers.

## Code

Paths are under `crates/toolcrab_platform/src/`.

- `macos/pasteboard.rs`: `write_general`, `read_general`.
- `windows/formats.rs`: `offer`, `offered_types`, `opaque_if_alpha_unset`.
- `windows/clipboard.rs`: `Raw::image_png`.
