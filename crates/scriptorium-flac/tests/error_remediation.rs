use std::collections::BTreeSet;

use scriptorium_flac::FlacError;

#[test]
fn flac_error_codes_and_remediations_unique_and_non_empty() {
    let variants = [
        FlacError::BadMagic,
        FlacError::MissingStreamInfo,
        FlacError::UnsupportedFormat("x"),
        FlacError::InvalidInput("x"),
        FlacError::Truncated,
        FlacError::BadSync,
        FlacError::BadHeaderCrc,
        FlacError::BadFrameCrc,
        FlacError::FrameOutOfOrder {
            expected: 1,
            got: 2,
        },
        FlacError::BadSubframe("x"),
    ];
    let mut codes = BTreeSet::new();
    let mut hints = BTreeSet::new();
    for err in &variants {
        let code = err.code();
        let hint = err.remediation();
        assert!(!code.is_empty());
        assert!(hint.len() >= 20, "short remediation for {code}: {hint}");
        assert!(codes.insert(code), "duplicate code: {code}");
        assert!(hints.insert(hint), "duplicate remediation: {hint}");
        let rendered = err.to_string();
        assert!(rendered.contains(code), "Display missing code for {code}");
        assert!(
            rendered.contains(hint),
            "Display missing remediation for {code}"
        );
    }
    assert_eq!(codes.len(), 10);
    assert_eq!(hints.len(), 10);
}
