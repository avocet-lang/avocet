/// Parse an absolute URL using the same rules on native and WASI targets.
pub(crate) fn parse_url(input: &str) -> std::io::Result<url::Url> {
    url::Url::parse(input)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
}

/// Common extension mappings. Unknown extensions are left to the caller.
/// Retained for `runtime/avocet-wasi` opcode 41 compatibility; `std.mime.from_extension` now
/// compiles directly from its Avocet body in `stdlib/std/mime.avo` (RFC-0026 Stage 3).
#[allow(dead_code)]
pub(crate) fn mime_from_extension(extension: &str) -> Option<&'static str> {
    Some(
        match extension
            .strip_prefix('.')
            .unwrap_or(extension)
            .to_ascii_lowercase()
            .as_str()
        {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "svg" => "image/svg+xml",
            "ico" => "image/vnd.microsoft.icon",
            "bmp" => "image/bmp",
            "tif" | "tiff" => "image/tiff",
            "txt" => "text/plain",
            "html" | "htm" => "text/html",
            "css" => "text/css",
            "js" | "mjs" => "text/javascript",
            "json" => "application/json",
            "pdf" => "application/pdf",
            "wasm" => "application/wasm",
            "zip" => "application/zip",
            _ => return None,
        },
    )
}
