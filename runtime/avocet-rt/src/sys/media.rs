use super::{arg, new_str, result, some_str};
use crate::collections::avocet_tagged_new1;

#[path = "../media.rs"]
mod shared;

/// # Safety
/// `input` is an Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_url_parse(input: *const u8) -> i64 {
    let input = unsafe { arg(input) };
    result("URL parse", shared::parse_url(input), |url| {
        let optional_str = |value: Option<&str>| value.map_or(0, |text| some_str(text) as i64);
        crate::std_abi::UrlRecord {
            scheme: new_str(url.scheme()),
            host: optional_str(url.host_str()),
            port: url
                .port()
                .map_or(0, |port| avocet_tagged_new1(1, i64::from(port)) as i64),
            path: new_str(url.path()),
            query: optional_str(url.query()),
            fragment: optional_str(url.fragment()),
        }
        .into_value()
    }) as i64
}

/// # Safety
/// `extension` is an Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_mime_from_extension(extension: *const u8) -> i64 {
    shared::mime_from_extension(unsafe { arg(extension) }).map_or(0, |mime| some_str(mime) as i64)
}
