pub use qrow_core::{
    activity, assistant, build_info, catalog, cell_format, chart_data, completion, connector, dbt,
    export, external_auth, logs, mcp, model, oidc, pagination, sql, storage, sync, tls, update,
    worker,
};

#[cfg(feature = "ui")]
mod assets;
#[cfg(feature = "ui")]
mod themes;
#[cfg(feature = "ui")]
pub mod ui;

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
        assert_eq!(
            version_label(),
            format_version_label(RELEASE_VERSION, COMMIT)
        );
    }
}
