use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

pub(crate) const SPARK_ICON: &str = "connection-type-icons/apache-spark.svg";
pub(crate) const POSTGRES_ICON: &str = "connection-type-icons/postgres.svg";
pub(crate) const APP_ICON: &str = "app-icons/qrow-256.png";
pub(crate) const APP_ICON_BYTES: &[u8] = include_bytes!("../assets/app-icons/qrow-256.png");
/// The small icon that MCP clients receive first.
pub(crate) const MCP_ICON_BYTES: &[u8] = include_bytes!("../assets/app-icons/qrow-64.png");
const TRINO_ICON: &str = "connection-type-icons/trino.svg";
pub(crate) fn connection_icon(database_type: crate::model::DatabaseType) -> &'static str {
    match database_type {
        crate::model::DatabaseType::Kyuubi => SPARK_ICON,
        crate::model::DatabaseType::Postgres => POSTGRES_ICON,
        crate::model::DatabaseType::Trino => TRINO_ICON,
    }
}

#[cfg(test)]
const TRIANGLE_ALERT_ICON: &str = "icons/triangle-alert.svg";
#[cfg(test)]
const CLIPBOARD_PASTE_ICON: &str = "icons/clipboard-paste.svg";
#[cfg(test)]
const STATUS_BAR_ICONS: [&str; 5] = [
    "icons/bot.svg",
    "icons/plug.svg",
    "icons/key-round.svg",
    "icons/activity.svg",
    "icons/circle-fading-arrow-up.svg",
];

// Icons outside the GPUI Kit default set. The assistant tool call cards use
// the icons after `Send`. The status bar uses `Activity`, `Plug`, and
// `KeyRound`. The Sign-ins sidebar uses `KeyRound`, and the Connections and
// Sign-ins sidebars use `ClipboardPaste`.
// The result toolbar uses `FileCode` for Copy query, `Pin`,
// `RotateCwSquare` for Transpose result, `Eye` for Inspect cell, and
// `ChartColumn` for Show chart. The Cell Value Inspector uses `TextWrap` for
// Wrap lines and `Braces` for its formatted view. The result chart controls
// use `ChartLine`, `ChartColumn`, `ChartScatter`, and `ChartBar`. The Logs
// toolbar uses `Trash` for Clear. The Connections search uses `ListFilter`.
// The conversation list toggle uses `List`. The status bar Updates button uses
// `CircleFadingArrowUp`. The Shortcuts settings page uses `Keyboard` for
// Find by keys. SQL autocomplete uses `Layers` for CTEs, `SquareFunction` for
// functions, and `Code` for keywords.
gpui_kit::assets::icon_assets!(
    QrowIconAssets,
    [
        TriangleAlert,
        Send,
        Pencil,
        CircleStop,
        Activity,
        Table,
        Database,
        Eye,
        RefreshCw,
        ListPlus,
        ScrollText,
        Table2,
        Columns3,
        KeyRound,
        Plug,
        ClipboardPaste,
        FileCode,
        Download,
        Pin,
        RotateCwSquare,
        Trash,
        ListFilter,
        List,
        CircleFadingArrowUp,
        Keyboard,
        Layers,
        SquareFunction,
        Code,
        GitBranch,
        TextWrap,
        Braces,
        ChartColumn,
        ChartLine,
        ChartScatter,
        ChartBar,
        ExternalLink,
    ]
);

/// The bundled fonts: IBM Plex Sans for the interface and JetBrains Mono for
/// SQL and logs, in the weights that the interface uses. Code uses only the
/// regular, bold, and italic styles of JetBrains Mono; a request for another
/// weight uses the nearest one. See NOTICE.
pub(crate) fn fonts() -> Vec<Cow<'static, [u8]>> {
    macro_rules! fonts {
        ($($path:literal),+ $(,)?) => {
            vec![$(Cow::Borrowed(include_bytes!(concat!("../assets/fonts/", $path)).as_slice())),+]
        };
    }
    fonts![
        "ibm-plex-sans/IBMPlexSans-Regular.ttf",
        "ibm-plex-sans/IBMPlexSans-Medium.ttf",
        "ibm-plex-sans/IBMPlexSans-SemiBold.ttf",
        "ibm-plex-sans/IBMPlexSans-Bold.ttf",
        "ibm-plex-sans/IBMPlexSans-Italic.ttf",
        "jetbrains-mono/JetBrainsMono-Regular.ttf",
        "jetbrains-mono/JetBrainsMono-Bold.ttf",
        "jetbrains-mono/JetBrainsMono-Italic.ttf",
    ]
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == SPARK_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/connection-type-icons/apache-spark.svg"
            ))));
        }
        if path == POSTGRES_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/connection-type-icons/postgres.svg"
            ))));
        }
        if path == TRINO_ICON {
            return Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/connection-type-icons/trino.svg"
            ))));
        }
        if path == APP_ICON {
            return Ok(Some(Cow::Borrowed(APP_ICON_BYTES)));
        }
        if let Some(icon) = QrowIconAssets.load(path)? {
            return Ok(Some(icon));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(QrowIconAssets.list(path)?);
        for asset in [SPARK_ICON, POSTGRES_ICON, TRINO_ICON, APP_ICON] {
            if asset.starts_with(path) {
                paths.push(asset.into());
            }
        }
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AssetSource;

    #[test]
    fn connection_icons_are_embedded_and_listed_for_each_database_type() {
        let paths = Assets.list("connection-type-icons/").unwrap();
        for kind in [
            crate::model::DatabaseType::Kyuubi,
            crate::model::DatabaseType::Postgres,
            crate::model::DatabaseType::Trino,
        ] {
            let path = connection_icon(kind);
            let bytes = Assets
                .load(path)
                .unwrap()
                .expect("embedded connection icon");
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
            assert!(paths.iter().any(|listed| listed == path));
        }
        assert_ne!(
            connection_icon(crate::model::DatabaseType::Kyuubi),
            connection_icon(crate::model::DatabaseType::Postgres),
        );
        assert_ne!(
            Assets.load(SPARK_ICON).unwrap(),
            Assets.load(POSTGRES_ICON).unwrap()
        );
    }

    #[test]
    fn triangle_alert_asset_is_available() {
        assert!(Assets.load(TRIANGLE_ALERT_ICON).unwrap().is_some());
        assert!(
            Assets
                .list("icons/")
                .unwrap()
                .iter()
                .any(|path| path == TRIANGLE_ALERT_ICON)
        );
    }

    #[test]
    fn status_bar_icons_are_available() {
        for icon in STATUS_BAR_ICONS {
            assert!(Assets.load(icon).unwrap().is_some(), "{icon} is missing");
        }
    }

    #[test]
    fn the_search_scope_icon_is_available() {
        assert!(Assets.load("icons/list-filter.svg").unwrap().is_some());
    }

    #[test]
    fn conversation_list_icon_is_embedded_and_listed() {
        use gpui_kit::assets::IconName;

        let path = IconName::List.path();
        let bytes = Assets.load(&path).unwrap().expect("conversation list icon");
        assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
        assert!(Assets.list("icons/").unwrap().contains(&path));
    }

    #[test]
    fn the_paste_sign_in_icon_is_available() {
        assert!(Assets.load(CLIPBOARD_PASTE_ICON).unwrap().is_some());
    }

    #[test]
    fn sql_completion_icons_are_embedded_and_listed() {
        use gpui_kit::assets::IconName;

        let listed = Assets.list("icons/").unwrap();
        for icon in [
            IconName::Layers,
            IconName::SquareFunction,
            IconName::Code,
            IconName::GitBranch,
        ] {
            let path = icon.path();
            let bytes = Assets
                .load(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{path} is missing"));
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
            assert!(listed.contains(&path), "{path} not listed");
        }
    }

    #[test]
    fn inspector_and_chart_icons_are_embedded_and_listed() {
        use gpui_kit::assets::IconName;

        let listed = Assets.list("icons/").unwrap();
        for icon in [
            IconName::Eye,
            IconName::TextWrap,
            IconName::ChartColumn,
            IconName::ChartLine,
            IconName::ChartScatter,
            IconName::ChartBar,
            IconName::ExternalLink,
        ] {
            let path = icon.path();
            let bytes = Assets
                .load(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{path} is missing"));
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
            assert!(listed.contains(&path), "{path} not listed");
        }
    }
}
