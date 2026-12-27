use windows::Win32::Graphics::DirectWrite::IDWriteFontCollection1;

// Probe the small, prioritized candidate list against GPUI's shared
// DirectWrite system collection. Calling resolve_font on missing families
// would reload that collection. Enumerating every localized family up front
// also leaves unrelated font metadata resident on font-heavy machines.
fn system_fonts() -> Option<IDWriteFontCollection1> {
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory5, DWRITE_FACTORY_TYPE_SHARED,
    };
    let mut collection = None;
    // SAFETY: same factory version, downloadable-font policy and update
    // flags as GPUI. The returned collection is thread-safe and shared.
    unsafe {
        let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        factory
            .GetSystemFontCollection(false, &mut collection, false)
            .ok()?;
    }
    collection
}

pub(super) fn installed(name: &str) -> Option<bool> {
    static FONTS: std::sync::OnceLock<Option<IDWriteFontCollection1>> = std::sync::OnceLock::new();
    let collection = FONTS.get_or_init(system_fonts).as_ref()?;
    if name.contains('\0') {
        return Some(false);
    }
    let mut index = 0;
    let mut exists = windows::core::BOOL::default();
    // SAFETY: the HSTRING and both writable outputs live through the call.
    unsafe {
        collection
            .FindFamilyName(&windows::core::HSTRING::from(name), &mut index, &mut exists)
            .ok()?;
    }
    Some(exists.as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directwrite_does_not_accept_fallbacks_or_truncated_names() {
        if installed("Consolas").is_some() {
            assert_eq!(installed("Termior-Missing-5E22FC"), Some(false));
            assert_eq!(installed("Consolas\0Fake"), Some(false));
        }
    }
}
