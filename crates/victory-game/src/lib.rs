//! Everything specific to the title: its container formats, build
//! identities, and the hooks we place in its code (located by per-build
//! offsets or byte-pattern signatures). What may and may not be stored here
//! is defined in docs/asset-policy.md.

pub mod dump;
pub mod rpf9;
pub mod sgd5;

/// A specific build of the title executable we know how to run.
#[derive(Debug, Clone, Copy)]
pub struct KnownBuild {
    /// Our own label, e.g. "1.0.0 retail".
    pub label: &'static str,
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
}

/// Builds we support.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    label: "1.0.2.1 retail",
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
}];

/// Looks up a build by the BLAKE3 hash of its executable.
pub fn identify(blake3_hex: &str) -> Option<&'static KnownBuild> {
    KNOWN_BUILDS
        .iter()
        .find(|b| b.blake3.eq_ignore_ascii_case(blake3_hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BLAKE3 of the retail 1.0.2.1 executable, from upstream PR #13.
    const RETAIL_1_0_2_1: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

    #[test]
    fn known_builds_contains_the_verified_retail_digest() {
        let build = KNOWN_BUILDS
            .iter()
            .find(|b| b.blake3.eq_ignore_ascii_case(RETAIL_1_0_2_1))
            .expect("the retail 1.0.2.1 digest is registered");
        assert_eq!(build.blake3, RETAIL_1_0_2_1);
    }

    #[test]
    fn identify_resolves_the_retail_digest_to_its_label() {
        let build = identify(RETAIL_1_0_2_1).expect("retail 1.0.2.1 is a known build");
        assert_eq!(build.label, "1.0.2.1 retail");
    }

    #[test]
    fn identify_returns_none_for_an_unknown_digest() {
        let unknown = "0000000000000000000000000000000000000000000000000000000000000000";
        assert!(identify(unknown).is_none());
    }

    #[test]
    fn identify_is_case_insensitive() {
        let upper = RETAIL_1_0_2_1.to_ascii_uppercase();
        assert_eq!(identify(&upper).map(|b| b.label), Some("1.0.2.1 retail"));

        let mixed = "B99F876b74D4a77f03AF5f878223B27bd647b5c35A79d5dECD9F716504239e93";
        assert_eq!(identify(mixed).map(|b| b.label), Some("1.0.2.1 retail"));
    }
}
