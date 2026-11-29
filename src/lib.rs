pub mod activity;
#[cfg(feature = "ui")]
mod assets;
pub mod assistant;
pub use qrow_build_info as build_info;
pub mod catalog;
pub mod completion;
pub mod connector;
pub mod dbt;
pub mod export;
pub mod external_auth;
pub mod logs;
pub mod model;
pub mod oidc;
pub mod pagination;
pub mod sql;
pub mod storage;
mod sync;
#[cfg(feature = "ui")]
mod themes;
pub mod tls;
#[cfg(feature = "ui")]
pub mod ui;
pub mod update;
pub mod worker;

#[cfg(test)]
mod build_info_tests {
    use crate::build_info::{
        COMMIT, RELEASE_VERSION, VERSION, format_version_label, version_label,
    };

    #[test]
    fn label_includes_a_known_commit() {
        assert_eq!(
            format_version_label("0.1.0", "dcc75d4f1a2b"),
            "0.1.0 (dcc75d4f1a2b)"
        );
    }

    #[test]
    fn label_falls_back_to_the_version_alone() {
        assert_eq!(format_version_label("0.1.0", ""), "0.1.0");
    }

    #[test]
    fn label_includes_a_nightly_release_version() {
        assert_eq!(
            format_version_label("0.1.0-nightly.20260921.7", "dcc75d4fd874"),
            "0.1.0-nightly.20260921.7 (dcc75d4fd874)"
        );
    }

    #[test]
    fn reexported_build_info_reports_version_and_commit() {
        assert!(!VERSION.is_empty());
        assert!(!RELEASE_VERSION.is_empty());
        assert!(version_label().starts_with(RELEASE_VERSION));
        assert!(
            COMMIT.is_empty()
                || (COMMIT.len() == 12 && COMMIT.chars().all(|c| c.is_ascii_hexdigit())),
            "unexpected commit: {COMMIT}"
        );
    }
}
