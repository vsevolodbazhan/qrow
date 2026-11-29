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
    #[test]
    fn reexported_build_info_reports_version() {
        assert!(!crate::build_info::VERSION.is_empty());
        assert!(!crate::build_info::RELEASE_VERSION.is_empty());
        assert!(crate::build_info::version_label().starts_with(crate::build_info::RELEASE_VERSION));
    }
}
