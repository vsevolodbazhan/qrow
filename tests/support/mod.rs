//! Launches the real Qrow window headlessly with an isolated workspace and
//! synthetic passwords. Real worker threads do real I/O, so waits use wall time.
//! The `ui` and `e2e` test binaries share this module; each uses a part of it.
#![allow(dead_code)]

pub mod assistant;
pub mod evidence;
pub mod fixture;
pub mod mcp;
pub mod oidc;
#[allow(unused_imports)]
pub use qrow_test_support::perf;
#[allow(unused_imports)]
pub use qrow_test_support::response_gate;
pub mod trino_protocol;
use anyhow::Result;
use gpui_kit::InputEvent as _;
use gpui_kit::test::ElementSnapshot;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Action, AnyWindowHandle, App, AppContext, Bounds, ClipboardItem, ElementId, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, TestAppContext,
    WeakEntity, Window, point, px, size,
};
use qrow::{
    model::{Profile, WORKSPACE_VERSION, Workspace},
    storage::{self, Credentials, MemoryTokenStore, TokenStore},
    tls::Trust,
    ui::{self, Browser, Environment, Qrow},
};
use std::{
    cell::Cell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Synthetic passwords. Records reads so tests can prove Keychain was not used.
#[derive(Default)]
pub struct MemoryCredentials {
    passwords: Mutex<HashMap<Uuid, String>>,
    reads: AtomicUsize,
    /// A test holds this lock to keep a password save in progress.
    pub saves: Mutex<()>,
    /// Password saves fail while this is true.
    pub refuse_saves: std::sync::atomic::AtomicBool,
}

impl MemoryCredentials {
    pub fn get(&self, id: Uuid) -> Option<String> {
        self.passwords.lock().unwrap().get(&id).cloned()
    }
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
    pub fn count(&self) -> usize {
        self.passwords.lock().unwrap().len()
    }
}

impl Credentials for MemoryCredentials {
    fn password(&self, id: Uuid) -> Result<Zeroizing<String>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.get(id)
            .map(Zeroizing::new)
            .ok_or_else(|| anyhow::anyhow!("No synthetic password for {id}"))
    }
    fn set_password(&self, id: Uuid, password: &str) -> Result<()> {
        let _allowed = self.saves.lock().unwrap();
        anyhow::ensure!(
            !self.refuse_saves.load(Ordering::SeqCst),
            "The synthetic password store refuses the save"
        );
        self.passwords.lock().unwrap().insert(id, password.into());
        Ok(())
    }
    fn delete_password(&self, id: Uuid) -> Result<()> {
        self.passwords.lock().unwrap().remove(&id);
        Ok(())
    }
}

/// The label of the saved-file action that shows a file in the file manager.
pub const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else if cfg!(windows) {
    "Reveal in File Explorer"
} else {
    "Open Containing Folder"
};

/// The observed element `id` inside the scope `scope`, when both exist in the
/// last frame. `TestWindowExt::within` panics when its scope is absent.
pub fn find_in(
    window: &Window,
    scope: impl Into<ElementId>,
    id: impl Into<ElementId>,
) -> Option<ElementSnapshot> {
    let (scope, id) = (scope.into(), id.into());
    gpui_kit::base::test_support::snapshots(window)
        .into_iter()
        .find(|element| element.path().last() == Some(&id) && element.path().contains(&scope))
}

/// Whether `id` is an observed element, or the scope of one, in the last frame.
pub fn present(window: &Window, id: &ElementId) -> bool {
    window.try_find(id.clone()).is_some()
        || elements(window)
            .iter()
            .any(|element| element.path().contains(id))
}

/// A point in the visible part of the open settings page, where the wheel
/// scrolls the page.
fn settings_page_position(window: &Window) -> Option<Point<Pixels>> {
    let settings = ElementId::Name("gpui_component::setting::settings::Settings".into());
    let page = ElementId::NamedInteger("resizable-panel".into(), 1);
    let middle = f32::from(window.viewport_size().height) / 2.;
    elements(window)
        .into_iter()
        .filter(|element| {
            let size = element.bounds().size;
            element.visible()
                && element.path().contains(&settings)
                && element.path().contains(&page)
                && f32::from(size.width) >= 4.
                && f32::from(size.height) >= 4.
        })
        .min_by(|a, b| {
            let distance = |e: &ElementSnapshot| (f32::from(e.bounds().center().y) - middle).abs();
            distance(a).total_cmp(&distance(b))
        })
        .map(|element| element.bounds().center())
}

/// Every observed element of the last frame.
pub fn elements(window: &Window) -> Vec<ElementSnapshot> {
    gpui_kit::base::test_support::snapshots(window)
}

/// Sidebar and query-tab content use the same centered header band.
pub fn assert_workspace_header_alignment(window: &Window, sidebar_action: &str) {
    let sidebar = bounds_of(window, sidebar_action);
    let tabs = bounds_of(window, "new-tab");
    let header = bounds_of(window, "sidebar-header");
    for action in [sidebar, tabs] {
        // Odd and even physical heights need different centers on the pixel grid.
        assert_eq!(
            action.top(),
            window.pixel_snap(header.center().y - action.size.height / 2.),
            "The header action {action:?} must use the centered header band {header:?}"
        );
    }
    let border = bounds_of(window, "sidebar-header-border");
    let title = bounds_of(window, "sidebar-title");
    // The query tabs are above the Logs and result tabs.
    let tab = elements(window)
        .into_iter()
        .filter(|element| element.role() == Some(gpui_kit::Role::Tab))
        .map(|element| element.bounds())
        .min_by(|a, b| f32::from(a.top()).total_cmp(&f32::from(b.top())))
        .expect("The workspace has a query tab");
    assert_eq!(border, header, "The separator covers the header frame");
    assert_eq!(header.top(), tab.top());
    assert_eq!(header.bottom(), tab.bottom());
    assert_eq!(
        title.size.height,
        window.pixel_snap(window.rem_size() * 1.25),
        "The sidebar title must use the query tab's line height"
    );
    assert_eq!(
        title.top(),
        window.pixel_snap(tab.center().y - title.size.height / 2.),
        "The sidebar title must use the tab's centered text layout"
    );
}

/// The content starts at the divider, including the editor's active gutter.
pub fn assert_workspace_divider_alignment(window: &Window, cx: &App) {
    use gpui_kit::component::ActiveTheme as _;

    let divider = bounds_of(window, "sidebar-divider");
    let editor = bounds_of(window, "sql-editor");
    let toolbar = bounds_of(window, "query-toolbar");
    assert_eq!(
        editor.bottom(),
        bounds_of(window, "editor-divider").top(),
        "The editor touches the results divider"
    );
    assert_eq!(
        divider.right(),
        editor.left(),
        "The editor touches the divider"
    );
    assert_eq!(
        divider.right(),
        toolbar.left(),
        "The toolbar touches the divider"
    );

    let active =
        gpui_kit::Background::from(cx.theme().highlight_theme.style.editor_active_line.unwrap());
    let editor = editor.scale(window.scale_factor());
    let quads = window.painted_quads();
    let row = quads
        .iter()
        .find(|quad| quad.background == active && editor.contains(&quad.bounds.center()))
        .expect("The editor paints its active row");
    let adjacent = point(
        divider.right().scale(window.scale_factor()) + px(0.5).scale(1.),
        row.bounds.center().y,
    );
    assert!(
        quads.iter().any(|quad| {
            quad.background == active
                && quad.bounds.contains(&adjacent)
                && quad.content_mask.bounds.contains(&adjacent)
        }),
        "The active gutter paints the first pixel after the divider"
    );
}

/// Compare the visual centers of the first line's capital letters.
pub fn assert_tooltip_header_center(window: &mut Window, cx: &App, secondary: &str) {
    use gpui_kit::component::ActiveTheme;
    use gpui_kit::{FontWeight, Styled, div};

    // The title is medium weight only above secondary lines.
    let title_weight = if ["status", "detail", "metadata"]
        .iter()
        .any(|part| window.try_find(format!("status-tooltip-{part}")).is_some())
    {
        FontWeight::MEDIUM
    } else {
        FontWeight::NORMAL
    };
    let mut title = div().text_sm().font_weight(title_weight);
    let mut secondary_style = div().text_xs();
    let center = |id: &str, font_size, weight, window: &mut Window| {
        let mut style = window.text_style();
        style.font_family = cx.theme().font_family.clone();
        style.font_size = font_size;
        style.font_weight = weight;
        let text = label(window, id.to_owned()).unwrap();
        let first = text.lines().next().unwrap_or_default().to_owned();
        let size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(
            first.clone().into(),
            size,
            &[style.to_run(first.len())],
            None,
        );
        let line_height =
            window.pixel_snap(style.line_height.to_pixels(size.into(), window.rem_size()));
        let baseline = window.pixel_snap(
            bounds_of(window, id).top()
                + (line_height - line.ascent - line.descent) / 2.
                + line.ascent,
        );
        let font = window.text_system().resolve_font(&style.font());
        let cap_height = window.text_system().cap_height(font, size);
        window.pixel_snap(baseline - cap_height / 2.)
    };
    let title_center = center(
        "status-tooltip-title",
        title.style().text.font_size.unwrap(),
        title_weight,
        window,
    );
    let secondary_center = center(
        secondary,
        secondary_style.style().text.font_size.unwrap(),
        FontWeight::NORMAL,
        window,
    );
    assert_eq!(
        title_center, secondary_center,
        "{secondary} visual center differs from the title's first line"
    );
}

/// The status is a secondary line below the title, at the same left edge.
pub fn assert_tooltip_status_below(window: &Window) {
    let title = bounds_of(window, "status-tooltip-title");
    let status = bounds_of(window, "status-tooltip-status");
    assert_eq!(
        title.left(),
        status.left(),
        "status starts at the title edge"
    );
    assert!(status.top() >= title.bottom(), "status is below the title");
}

/// Connection fields stack without an extra blank spacer between rows.
pub fn assert_tooltip_metadata_rows(window: &Window) {
    let host = bounds_of(window, "status-tooltip-Host");
    let user = bounds_of(window, "status-tooltip-User");
    assert_eq!(host.left(), user.left());
    assert_eq!(
        host.bottom(),
        user.top(),
        "metadata rows have an extra spacer"
    );
}

/// The labels of every observed element, for failure messages.
pub fn labels(window: &Window) -> Vec<String> {
    let mut labels: Vec<_> = elements(window)
        .iter()
        .filter_map(|element| element.label().map(str::to_owned))
        .filter(|label| !label.is_empty())
        .collect();
    labels.sort();
    labels
}

/// Whether an observed element has a label that contains `text`.
pub fn shows(window: &Window, text: &str) -> bool {
    elements(window)
        .iter()
        .any(|element| element.label().is_some_and(|label| label.contains(text)))
}

/// The label of the observed element `id`.
pub fn label(window: &Window, id: impl Into<ElementId>) -> Option<String> {
    window
        .try_find(id)
        .and_then(|element| element.label().map(str::to_owned))
}

/// The accessibility value of the observed element `id`.
pub fn value(window: &Window, id: impl Into<ElementId>) -> Option<String> {
    window
        .try_find(id)
        .and_then(|element| element.value().map(str::to_owned))
}

/// The index of the item labelled `item` in the open menu `scope`
/// ("popup-menu" or "submenu").
pub fn menu_item(window: &mut Window, scope: &str, item: &str) -> Option<usize> {
    if window.try_find(scope.to_owned()).is_none()
        && find_in(window, scope.to_owned(), 0usize).is_none()
    {
        return None;
    }
    let scoped = window.within(scope.to_owned());
    (0..64).find(|index| {
        scoped
            .try_find(*index)
            .is_some_and(|entry| entry.label() == Some(item))
    })
}

/// The observed element labelled exactly `text`.
pub fn labelled(window: &Window, text: &str) -> Option<ElementSnapshot> {
    elements(window)
        .into_iter()
        .find(|element| element.label() == Some(text))
}

/// The observed elements whose labels start with `prefix`.
pub fn labelled_starting(window: &Window, prefix: &str) -> Vec<ElementSnapshot> {
    elements(window)
        .into_iter()
        .filter(|element| {
            element
                .label()
                .is_some_and(|label| label.starts_with(prefix))
        })
        .collect()
}

/// The bounds of the observed element `id`, or of the element labelled
/// `id` when no element has that ID.
pub fn bounds_of(window: &Window, id: &str) -> Bounds<Pixels> {
    window
        .try_find(id.to_owned())
        .or_else(|| labelled(window, id))
        .unwrap_or_else(|| panic!("No element {id}. Labels: {:?}", labels(window)))
        .bounds()
}

/// A catalog icon stays before the name and on the row's centerline.
pub fn assert_catalog_icon(window: &Window, row: &str) {
    let icon = window.find(format!("{row}\u{1f}icon"));
    let name = bounds_of(window, &format!("{row}\u{1f}label"));
    assert!(icon.visible(), "The catalog icon must be visible");
    let icon = icon.bounds();
    assert!(icon.size.width > px(0.) && icon.size.height > px(0.));
    assert!(icon.right() < name.left(), "The icon must precede the name");
    assert!(
        (icon.center().y - name.center().y).abs() <= px(0.5),
        "The icon must share the name's centerline"
    );
}

/// Catalog keyboard selection, independent of whether the row paints a fill.
pub fn selected_tree_rows(window: &Window) -> Vec<String> {
    elements(window)
        .into_iter()
        .filter(|element| {
            element.role() == Some(gpui_kit::Role::TreeItem) && element.selected() == Some(true)
        })
        .filter_map(|element| element.label().map(str::to_owned))
        .collect()
}

/// Only the current query connection paints a fill: a tint of the accent
/// color.
pub fn assert_connection_highlight(window: &Window, cx: &App, profile: Uuid, active: bool) {
    use gpui_kit::component::ActiveTheme as _;
    let center = window
        .find(connection_row(profile))
        .bounds()
        .scale(window.scale_factor())
        .center();
    let primary = cx.theme().primary;
    let fills: Vec<_> = window
        .painted_quads()
        .into_iter()
        .filter(|quad| quad.bounds.contains(&center) && quad.content_mask.bounds.contains(&center))
        .filter_map(|quad| quad.background.as_solid())
        .filter(|fill| fill.a > 0.)
        .collect();
    let tinted = fills.iter().any(|fill| {
        (fill.h, fill.s, fill.l) == (primary.h, primary.s, primary.l) && fill.a < primary.a
    });
    assert_eq!(
        tinted, active,
        "Unexpected current-connection fill: {fills:?}"
    );
    for fill in [cx.theme().sidebar_accent, cx.theme().list_active] {
        assert!(
            !fills.contains(&fill),
            "A connection row has a gray fill: {fills:?}"
        );
    }
}

/// A keyboard root has a visible outline, even without a disclosure arrow.
pub fn assert_connection_keyboard_position(
    window: &Window,
    cx: &App,
    profile: Uuid,
    expected: bool,
) {
    let bounds = window.find(connection_row(profile)).bounds();
    assert_eq!(
        has_focus_outline(window, cx, bounds),
        expected,
        "Unexpected connection keyboard outline at {bounds:?}"
    );
}

/// The selected schema, table, or column row labelled `row` has the focus
/// outline and no selection fill.
pub fn assert_tree_row_outline(window: &Window, cx: &App, row: &str, expected: bool) {
    use gpui_kit::component::ActiveTheme as _;
    let bounds = labelled(window, row)
        .unwrap_or_else(|| panic!("No tree row {row}"))
        .bounds();
    assert_eq!(
        has_focus_outline(window, cx, bounds),
        expected,
        "Unexpected tree row outline of {row}"
    );
    let center = bounds.scale(window.scale_factor()).center();
    assert!(
        !window.painted_quads().into_iter().any(|quad| {
            quad.bounds.contains(&center)
                && quad.background == gpui_kit::Background::from(cx.theme().list_active)
        }),
        "The tree row {row} has a selection fill"
    );
}

/// A ring-colored outline around the center of `bounds`.
fn has_focus_outline(window: &Window, cx: &App, bounds: Bounds<Pixels>) -> bool {
    use gpui_kit::component::ActiveTheme as _;
    let center = bounds.scale(window.scale_factor()).center();
    window.painted_quads().into_iter().any(|quad| {
        quad.bounds.contains(&center)
            && quad.border_color == cx.theme().ring
            && quad.border_widths.top > px(0.).scale(window.scale_factor())
            // Transparent outlines paint only the border band, not the center.
            && quad.content_mask.bounds.contains(&point(
                center.x,
                quad.bounds.top() + quad.border_widths.top / 2.,
            ))
    })
}

/// The painted status dots in a region.
fn dots_in(window: &Window, bounds: Bounds<Pixels>) -> Vec<gpui_kit::Quad> {
    let bounds = bounds.scale(window.scale_factor());
    let dot_size = px(6.).scale(window.scale_factor());
    window
        .painted_quads()
        .into_iter()
        .filter(|quad| {
            quad.bounds.size.width == dot_size
                && quad.bounds.size.height == dot_size
                && bounds.contains(&quad.bounds.center())
                && quad.content_mask.bounds.contains(&quad.bounds.center())
        })
        .collect()
}

/// One painted dot in a region, in the expected theme color.
fn assert_dot_in(window: &Window, bounds: Bounds<Pixels>, expected: Option<gpui_kit::Hsla>) {
    let dots = dots_in(window, bounds);
    assert_eq!(dots.len(), usize::from(expected.is_some()), "{dots:?}");
    if let Some(color) = expected {
        assert_eq!(dots[0].background, gpui_kit::Background::from(color));
    }
}

/// The bounds of the tab with a visible Close control.
fn tab_bounds(window: &Window, tab: Uuid) -> Bounds<Pixels> {
    let close = window.find(format!("close-tab-{tab}"));
    assert!(close.visible(), "The Close control is hidden");
    elements(window)
        .into_iter()
        .find(|element| {
            element.role() == Some(gpui_kit::Role::Tab)
                && element.bounds().contains(&close.bounds().center())
        })
        .expect("The Close control is inside a tab")
        .bounds()
}

/// A tab paints one status dot and keeps its Close control visible.
pub fn assert_tab_dot(window: &Window, tab: Uuid, expected: Option<gpui_kit::Hsla>) {
    assert_dot_in(window, tab_bounds(window, tab), expected);
}

/// Whether a tab paints the expected status dot. Use it to wait for a dot
/// that background work, like a keep-alive, can change for a moment.
pub fn shows_tab_dot(window: &Window, tab: Uuid, expected: Option<gpui_kit::Hsla>) -> bool {
    let dots: Vec<_> = dots_in(window, tab_bounds(window, tab))
        .into_iter()
        .map(|quad| quad.background)
        .collect();
    dots == expected
        .map(gpui_kit::Background::from)
        .into_iter()
        .collect::<Vec<_>>()
}

/// A connection row paints one dot in the expected theme color.
pub fn assert_connection_dot(window: &Window, profile: Uuid, expected: gpui_kit::Hsla) {
    let dot = window.find(format!("connection-status-{profile}"));
    assert!(dot.visible(), "The connection dot is hidden");
    let row = elements(window)
        .into_iter()
        .find(|element| {
            element.role() == Some(gpui_kit::Role::TreeItem)
                && element.bounds().contains(&dot.bounds().center())
        })
        .expect("The connection dot is inside a tree row");
    assert_dot_in(window, row.bounds(), Some(expected));
}

/// A schema or relation error paints one red dot inside its Activity button.
pub fn assert_catalog_error_dot(window: &Window, id: &str, expected: gpui_kit::Hsla) {
    let dot = window.find(id.to_owned());
    assert!(dot.visible(), "The catalog error dot is hidden");
    assert_eq!(dot.role(), Some(gpui_kit::Role::Button));
    assert_dot_in(window, dot.bounds(), Some(expected));
}

/// A sign-in row paints the shared dot in the expected theme color.
pub fn assert_sign_in_dot(window: &Window, sign_in: Uuid, expected: gpui_kit::Hsla) {
    let dot = window.find(format!("sign-in-status-{sign_in}"));
    assert!(dot.visible(), "The sign-in dot is hidden");
    assert_eq!(dot.role(), Some(gpui_kit::Role::Status));
    assert!(
        window
            .find(format!("sign-in-{sign_in}"))
            .bounds()
            .contains(&dot.bounds().center())
    );
    // The dot shares the centerline of the last header action.
    let lane = window.find("add-sign-in").bounds().center().x;
    assert!(
        (dot.bounds().center().x - lane).abs() <= gpui_kit::px(0.5),
        "The sign-in dot {:?} must be under New sign-in at {lane:?}",
        dot.bounds()
    );
    assert_dot_in(window, dot.bounds(), Some(expected));
}

/// Clicks the center of an observed element, as `TestWindowExt::click` does
/// for an ID. Use it for elements that GPUI Kit owns and does not name, like
/// the search field of Settings. Prefer IDs for Qrow's own controls.
pub fn click_element(window: &mut Window, element: &ElementSnapshot, cx: &mut App) {
    pointer_click(window, element, MouseButton::Left, cx);
}

/// Presses and releases `button` at the center of an observed element.
pub fn pointer_click(
    window: &mut Window,
    element: &ElementSnapshot,
    button: MouseButton,
    cx: &mut App,
) {
    pointer_click_with(window, element, button, Modifiers::default(), cx);
}

/// Presses and releases `button` with `modifiers` held, at the center of an
/// observed element.
pub fn pointer_click_with(
    window: &mut Window,
    element: &ElementSnapshot,
    button: MouseButton,
    modifiers: Modifiers,
    cx: &mut App,
) {
    assert!(element.visible(), "{:?} is not visible", element.path());
    let position = element.bounds().center();
    window.dispatch_event(
        MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
}

/// Drag the left pointer between two visible elements.
pub fn pointer_drag(
    window: &mut Window,
    from: &ElementSnapshot,
    to: &ElementSnapshot,
    cx: &mut App,
) {
    assert!(from.visible() && to.visible());
    let modifiers = Modifiers::default();
    window.dispatch_event(
        MouseDownEvent {
            button: MouseButton::Left,
            position: from.bounds().center(),
            modifiers,
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        MouseMoveEvent {
            position: to.bounds().center(),
            pressed_button: Some(MouseButton::Left),
            modifiers,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        MouseUpEvent {
            button: MouseButton::Left,
            position: to.bounds().center(),
            modifiers,
            click_count: 1,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
}

/// The label of a result cell. Column 0 holds the row number.
pub fn cell(window: &Window, row: usize, column: usize) -> Option<String> {
    find_in(window, ("row", row), ("cell", column)).and_then(|cell| cell.label().map(str::to_owned))
}

/// The label of a result column header. Column 0 is the row number column.
pub fn header(window: &Window, column: usize) -> Option<String> {
    window
        .try_find(("column-header", column))
        .and_then(|header| header.label().map(str::to_owned))
}

/// The sign-in tokens, trusted authorities, and browser of a test window.
#[derive(Clone)]
pub struct SignIns {
    pub tokens: Arc<dyn TokenStore>,
    pub trust: Trust,
    pub browser: Option<Browser>,
}

impl SignIns {
    pub fn new(trust: Trust, browser: Option<Browser>) -> Self {
        Self {
            tokens: Arc::new(MemoryTokenStore::default()),
            trust,
            browser,
        }
    }
}

pub struct TestApp {
    pub window: AnyWindowHandle,
    /// The view of the window, for state that no control reaches, like the
    /// in-memory Activity of a performance probe. The window owns the view,
    /// so a closed window releases it and its workspace lock.
    pub qrow: WeakEntity<Qrow>,
    pub credentials: Arc<MemoryCredentials>,
    pub sign_ins: Option<SignIns>,
    /// How often Qrow hid its closed window. The test platform cannot.
    pub hides: Rc<Cell<usize>>,
    workspace: PathBuf,
    actions: Mutex<Vec<String>>,
    _directory: TempDir,
}

fn count_hides(hides: &Rc<Cell<usize>>) -> ui::HideWindow {
    let hides = hides.clone();
    Rc::new(move |_, _| hides.set(hides.get() + 1))
}

impl TestApp {
    /// Opens Qrow on `workspace`, saved to a new temporary directory.
    pub fn launch(cx: &mut TestAppContext, workspace: Workspace) -> Self {
        Self::launch_with(cx, workspace, MemoryCredentials::default())
    }

    pub fn launch_with(
        cx: &mut TestAppContext,
        workspace: Workspace,
        credentials: MemoryCredentials,
    ) -> Self {
        Self::launch_in(cx, tempfile::tempdir().unwrap(), workspace, credentials)
    }

    /// Opens Qrow on `workspace` with these sign-in tokens, authorities, and
    /// browser.
    pub fn launch_with_sign_ins(
        cx: &mut TestAppContext,
        workspace: Workspace,
        credentials: MemoryCredentials,
        sign_ins: SignIns,
    ) -> Self {
        Self::open(
            cx,
            tempfile::tempdir().unwrap(),
            Some(workspace),
            credentials,
            Some(sign_ins),
            None,
        )
    }

    /// Opens Qrow on `workspace` with this update setup, for example a local
    /// release server.
    pub fn launch_with_updates(
        cx: &mut TestAppContext,
        workspace: Workspace,
        updates: qrow::update::Setup,
    ) -> Self {
        Self::open(
            cx,
            tempfile::tempdir().unwrap(),
            Some(workspace),
            MemoryCredentials::default(),
            None,
            Some(updates),
        )
    }

    /// Opens Qrow with its built-in demo data, which saves nothing.
    pub fn launch_demo(cx: &mut TestAppContext) -> Self {
        Self::open(
            cx,
            tempfile::tempdir().unwrap(),
            None,
            MemoryCredentials::default(),
            None,
            None,
        )
    }

    /// Opens Qrow on `workspace`, saved in `directory`.
    pub fn launch_in(
        cx: &mut TestAppContext,
        directory: TempDir,
        workspace: Workspace,
        credentials: MemoryCredentials,
    ) -> Self {
        Self::open(cx, directory, Some(workspace), credentials, None, None)
    }

    /// Opens Qrow on a managed multi-workspace store in `directory`.
    pub fn launch_store(
        cx: &mut TestAppContext,
        directory: TempDir,
        credentials: MemoryCredentials,
    ) -> Self {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            cx.set_reduce_motion(true);
        });
        let data_dir = directory.path().to_path_buf();
        let credentials = Arc::new(credentials);
        let environment =
            Environment::isolated_store(data_dir.clone(), data_dir.clone(), credentials.clone());
        let hides = Rc::new(Cell::new(0));
        let environment = environment.with_hide_window(count_hides(&hides));
        let mut qrow = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Qrow::new(environment, Instant::now(), window, cx));
            qrow = Some(view.downgrade());
            ui::root(view, window, cx)
        });
        let workspace = storage::resolve_active_workspace_path(&data_dir)
            .unwrap_or_else(|_| data_dir.join("workspace.json"));
        let app = Self {
            window: window.into(),
            qrow: qrow.expect("The window has a Qrow view"),
            credentials,
            sign_ins: None,
            hides,
            workspace,
            actions: Mutex::new(Vec::new()),
            _directory: directory,
        };
        app.update(cx, |window, cx| window.render_frame(cx));
        app
    }

    pub fn data_dir(&self) -> &Path {
        self._directory.path()
    }

    /// Opens Qrow on `workspace` in `directory`, or on the demo data.
    fn open(
        cx: &mut TestAppContext,
        directory: TempDir,
        workspace: Option<Workspace>,
        credentials: MemoryCredentials,
        sign_ins: Option<SignIns>,
        updates: Option<qrow::update::Setup>,
    ) -> Self {
        let file = workspace.map(|workspace| {
            serde_json::to_value(Workspace {
                version: WORKSPACE_VERSION,
                ..workspace
            })
            .unwrap()
        });
        Self::open_file(cx, directory, file, credentials, sign_ins, updates)
    }

    /// Opens Qrow on a workspace file with this JSON, which can have fields
    /// that the model does not know, like a file of a newer version.
    pub fn launch_json(cx: &mut TestAppContext, file: serde_json::Value) -> Self {
        Self::open_file(
            cx,
            tempfile::tempdir().unwrap(),
            Some(file),
            MemoryCredentials::default(),
            None,
            None,
        )
    }

    fn open_file(
        cx: &mut TestAppContext,
        directory: TempDir,
        file: Option<serde_json::Value>,
        credentials: MemoryCredentials,
        sign_ins: Option<SignIns>,
        updates: Option<qrow::update::Setup>,
    ) -> Self {
        // Worker and saver threads wake the UI. GPUI's deterministic
        // scheduler rejects wakes from other threads unless parking is allowed.
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            // GPUI animations use wall time, which the test clock does not
            // control. Reduced motion settles dialogs on their first frame.
            cx.set_reduce_motion(true);
        });
        let path = directory.path().join("workspace.json");
        let credentials = Arc::new(credentials);
        let environment = match file {
            Some(file) => {
                std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
                let mut environment = Environment::isolated(path.clone(), credentials.clone());
                if let Some(updates) = updates {
                    environment = environment.with_updates(updates);
                }
                match &sign_ins {
                    Some(sign_ins) => environment.with_sign_ins(
                        sign_ins.tokens.clone() as Arc<dyn TokenStore>,
                        sign_ins.trust.clone(),
                        sign_ins.browser.clone(),
                    ),
                    None => environment,
                }
            }
            None => Environment::demo(),
        };
        let hides = Rc::new(Cell::new(0));
        let environment = environment.with_hide_window(count_hides(&hides));
        let mut qrow = None;
        let window = cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Qrow::new(environment, Instant::now(), window, cx));
            qrow = Some(view.downgrade());
            ui::root(view, window, cx)
        });
        let app = Self {
            window: window.into(),
            qrow: qrow.expect("The window has a Qrow view"),
            credentials,
            sign_ins,
            hides,
            workspace: path,
            actions: Mutex::new(Vec::new()),
            _directory: directory,
        };
        app.update(cx, |window, cx| window.render_frame(cx));
        app
    }

    /// Runs `f` in the window that has the keyboard: the Settings window
    /// while it is open, else the main window.
    pub fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        let target = self.settings_window(cx).unwrap_or(self.window);
        cx.update_window(target, |_, window, cx| f(window, cx))
            .expect("Qrow window closed")
    }

    /// Runs `f` in the main window, also while Settings is open.
    pub fn update_main<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| f(window, cx))
            .expect("Qrow window closed")
    }

    /// The Settings window, while it is open.
    pub fn settings_window(&self, cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
        let qrow = self.qrow.upgrade()?;
        cx.read(|cx| qrow.read(cx).settings_window())
    }

    pub fn click(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        self.record(format!("click {id:?}"));
        self.reveal(cx, &id);
        self.update(cx, |window, cx| window.click(id, cx));
    }

    /// Clicks near the start of an element, at its vertical center, for
    /// controls whose buttons can sit at their center, like a shortcut field
    /// with long key names.
    pub fn click_start(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        self.record(format!("click the start of {id:?}"));
        self.reveal(cx, &id);
        self.update(cx, |window, cx| {
            let bounds = window.find(id).bounds();
            let position = point(bounds.left() + px(8.), bounds.center().y);
            let modifiers = Modifiers::default();
            window.dispatch_event(
                MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
    }

    /// Waits for an enabled, visible control, then dispatches input once.
    /// Use `click` directly when testing disabled controls.
    pub fn click_ready(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        self.reveal(cx, &id);
        self.wait_until(
            cx,
            &format!("{id:?} to accept input"),
            Duration::from_secs(10),
            |window, _| {
                window
                    .try_find(id.clone())
                    .is_some_and(|element| element.visible() && element.is_clickable())
            },
        );
        self.click(cx, id);
    }

    fn record(&self, action: String) {
        let mut actions = self.actions.lock().unwrap();
        if actions.len() == 100 {
            actions.remove(0);
        }
        actions.push(action);
    }

    /// Scrolls the element `id` into view when it is in the window but out of
    /// the visible part of its scroll container, like a row low on a
    /// settings page.
    pub fn reveal(&self, cx: &mut TestAppContext, id: &ElementId) {
        let hidden = self.update(cx, |window, _| match window.try_find(id.clone()) {
            Some(element) => !element.visible(),
            None => settings_page_position(window).is_some(),
        });
        if hidden && let ElementId::Name(name) = id {
            self.scroll_to(cx, name.as_ref());
        }
    }

    /// Opens the page `title` of the Connection Settings dialog with its
    /// sidebar item.
    /// Selects a page of the Settings window in its sidebar.
    pub fn settings_page(&self, cx: &mut TestAppContext, title: &str) {
        let index = [
            "Appearance",
            "General",
            "Export",
            "Assistant",
            "MCP",
            "Shortcuts",
            "Updates",
        ]
        .iter()
        .filter(|page| cfg!(not(target_os = "windows")) || **page != "General")
        .position(|page| *page == title)
        .unwrap_or_else(|| panic!("No Settings page {title}"));
        let item = ElementId::Name(format!("0-{index}").into());
        self.update(cx, |window, cx| {
            let element = elements(window)
                .into_iter()
                .find(|element| {
                    element.path().last() == Some(&item)
                        && element.path().contains(&ElementId::Name("settings".into()))
                })
                .unwrap_or_else(|| panic!("No sidebar item for the Settings page {title}"));
            click_element(window, &element, cx);
            window.render_frame(cx);
        });
        self.settle(cx);
    }

    pub fn connection_page(&self, cx: &mut TestAppContext, title: &str) {
        let index = ["General", "Export", "Metadata", "dbt", "Assistant"]
            .iter()
            .position(|page| *page == title)
            .unwrap_or_else(|| panic!("No connection page {title}"));
        let item = ElementId::Name(format!("0-{index}").into());
        self.update(cx, |window, cx| {
            let element = elements(window)
                .into_iter()
                .find(|element| {
                    element.path().last() == Some(&item)
                        && element
                            .path()
                            .contains(&ElementId::Name("connection-settings".into()))
                })
                .unwrap_or_else(|| panic!("No sidebar item for the connection page {title}"));
            click_element(window, &element, cx);
            window.render_frame(cx);
        });
        self.settle(cx);
    }

    pub fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.record(format!("press {key}"));
        self.update(cx, |window, cx| window.press(key, cx));
    }

    /// Dispatches an action as a key binding or a menu item does, in the main
    /// window, which handles the application commands.
    pub fn dispatch(&self, cx: &mut TestAppContext, action: impl Action) {
        self.update_main(cx, |window, cx| {
            window.dispatch_action(action.boxed_clone(), cx)
        });
    }

    /// Clicks the reset button of the shown Settings page, named like
    /// "Reset appearance", and confirms the reset.
    pub fn reset_settings_page(&self, cx: &mut TestAppContext, label: &str) {
        self.click_labelled(cx, label);
        self.wait_for(cx, "confirm-reset-page");
        self.click(cx, "confirm-reset-page");
        self.wait_gone(cx, "confirm-reset-page");
    }

    /// Waits until the element `id` is in the frame.
    pub fn wait_for(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        let what = format!("{id:?}");
        self.wait_until(cx, &what, Duration::from_secs(10), |window, _| {
            present(window, &id)
        });
    }

    /// Waits until the element `id` has left the frame.
    pub fn wait_gone(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        let what = format!("{id:?} to close");
        self.wait_until(cx, &what, Duration::from_secs(10), |window, _| {
            !present(window, &id)
        });
    }

    /// Clicks the element labelled exactly `text`.
    pub fn click_labelled(&self, cx: &mut TestAppContext, text: &str) {
        self.wait_until(cx, text, Duration::from_secs(10), |window, _| {
            labelled(window, text).is_some()
        });
        self.update(cx, |window, cx| {
            let element = labelled(window, text).unwrap();
            click_element(window, &element, cx);
        });
    }

    /// Replaces the text of the focused input after clicking the element
    /// labelled `text`.
    pub fn fill_labelled(&self, cx: &mut TestAppContext, text: &str, value: &str) {
        self.click_labelled(cx, text);
        self.update(cx, |window, cx| {
            window.press("secondary-a", cx);
            if value.is_empty() {
                window.press("backspace", cx);
            } else {
                window.input(value, cx);
            }
        });
    }

    /// Opens the select `id` and chooses `option`. A searchable select filters
    /// to the option; another select moves down its list with the keyboard.
    /// Each attempt confirms the next option, and the list opens at the
    /// confirmed option, so one step down per attempt reaches every option.
    /// A list without a confirmed option needs one more step to reach its
    /// first option, so an attempt that confirms nothing adds a step.
    pub fn select(&self, cx: &mut TestAppContext, id: &str, option: &str) {
        self.reveal(cx, &id.to_owned().into());
        let chosen = |app: &Self, cx: &mut TestAppContext| {
            app.settle(cx);
            app.update(cx, |window, _| {
                value(window, id.to_owned()).as_deref() == Some(option)
            })
        };
        self.update(cx, |window, cx| {
            window.within(id.to_owned()).click("input", cx)
        });
        self.settle(cx);
        self.update(cx, |window, cx| window.input(option, cx));
        self.settle(cx);
        self.press(cx, "enter");
        if chosen(self, cx) {
            return;
        }
        let shown = |app: &Self, cx: &mut TestAppContext| {
            app.update(cx, |window, _| value(window, id.to_owned()))
        };
        let mut downs = 1;
        for _ in 1..10 {
            let before = shown(self, cx);
            self.update(cx, |window, cx| {
                window.within(id.to_owned()).click("input", cx)
            });
            self.settle(cx);
            for _ in 0..downs {
                self.press(cx, "down");
            }
            self.press(cx, "enter");
            if chosen(self, cx) {
                return;
            }
            downs = if shown(self, cx) == before {
                downs + 1
            } else {
                1
            };
        }
        panic!("{id} has no option {option}");
    }

    pub fn select_json(&self, cx: &mut TestAppContext, style: &str) {
        self.select(cx, "export-format", "JSON");
        self.select(cx, "export-json-style", style);
    }

    /// Runs the queued work of the UI, like deferred updates of a select.
    pub fn settle(&self, cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        self.update(cx, |window, cx| window.render_frame(cx));
    }

    /// The value of the stepper `id` of Settings.
    pub fn stepper(&self, cx: &mut TestAppContext, id: &str) -> String {
        self.update(cx, |window, _| {
            window
                .within(id.to_owned())
                .find("value")
                .value()
                .unwrap_or_default()
                .to_owned()
        })
    }

    /// Clicks `button` ("increment" or "decrement") of the stepper `id` and
    /// waits for `expected`.
    pub fn step(&self, cx: &mut TestAppContext, id: &str, button: &str, expected: &str) {
        self.update(cx, |window, cx| {
            window.within(id.to_owned()).click(button.to_owned(), cx)
        });
        self.wait_until(
            cx,
            &format!("{id} to show {expected}"),
            Duration::from_secs(10),
            |window, _| {
                window
                    .within(id.to_owned())
                    .try_find("value")
                    .and_then(|v| v.value().map(str::to_owned))
                    .as_deref()
                    == Some(expected)
            },
        );
    }

    /// Right-clicks the element labelled exactly `text` and waits for its menu.
    pub fn context_menu_labelled(&self, cx: &mut TestAppContext, text: &str) {
        self.wait_until(cx, text, Duration::from_secs(10), |window, _| {
            labelled(window, text).is_some()
        });
        self.open_context_menu(cx, text, |window, cx| {
            if let Some(element) = labelled(window, text) {
                pointer_click(window, &element, MouseButton::Right, cx);
            }
        });
    }

    /// Right-clicks with `click` until a context menu opens. A click while a
    /// dialog closes reaches its fading backdrop and opens nothing, so the
    /// helper clicks again when no menu opened after about half a second.
    fn open_context_menu(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        mut click: impl FnMut(&mut Window, &mut App),
    ) {
        self.update(cx, |window, cx| click(window, cx));
        let menu = ElementId::Name("popup-menu".into());
        let mut polls = 0;
        self.wait_until(
            cx,
            &format!("the context menu of {what}"),
            Duration::from_secs(10),
            |window, cx| {
                if present(window, &menu) {
                    return true;
                }
                polls += 1;
                if polls % 10 == 0 {
                    click(window, cx);
                }
                false
            },
        );
    }

    /// Scrolls the container of `target` with the wheel until `target` is
    /// visible, like a user who scrolls a form to a field below its fold or
    /// back to a field above it. The
    /// wheel turns over a visible element of the same container. A snapshot
    /// is visible when any part of it shows, so a target gets one more step
    /// in either direction, which shows all of it.
    pub fn scroll_to(&self, cx: &mut TestAppContext, target: &str) {
        let mut positions = Vec::new();
        let mut extra_step = true;
        for _ in 0..45 {
            let position = self.update(cx, |window, _| {
                // A settings page renders only the groups near its visible
                // part, so a row lower on the page is not in the frame yet.
                let Some(element) = window.try_find(target.to_owned()) else {
                    return settings_page_position(window).map(|position| (position, true));
                };
                let low = element.bounds().center().y > window.viewport_size().height / 2.;
                if element.visible() && !extra_step {
                    return None;
                }
                if element.visible() {
                    extra_step = false;
                }
                // A settings page scrolls in a list inside the page panel of
                // the Settings component.
                let depth = element
                    .path()
                    .iter()
                    .rposition(|id| format!("{id:?}").contains("Scrollable"))
                    .or_else(|| {
                        element
                            .path()
                            .iter()
                            .rposition(|id| format!("{id:?}").contains("resizable-panel"))
                            .map(|depth| depth + 1)
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "The target is not in a scroll container: {:?}",
                            element.path()
                        )
                    });
                let container = &element.path()[..=depth];
                // The visible element nearest the middle of the window is in
                // the scroll area. One at its edge can be under a footer, and
                // a large wrapper can have its center outside the window.
                // Snapshots have no order, so the choice must not depend on
                // it.
                let middle = f32::from(window.viewport_size().height) / 2.;
                elements(window)
                    .into_iter()
                    .filter(|other| {
                        // An element without area, like a focus marker, can
                        // sit outside the scroll viewport.
                        let size = other.bounds().size;
                        other.visible()
                            && other.path().starts_with(container)
                            && f32::from(size.width) >= 4.
                            && f32::from(size.height) >= 4.
                    })
                    .min_by(|a, b| {
                        let key = |e: &ElementSnapshot| {
                            (
                                (f32::from(e.bounds().center().y) - middle).abs(),
                                f32::from(e.bounds().size.width)
                                    * f32::from(e.bounds().size.height),
                            )
                        };
                        let (a, b) = (key(a), key(b));
                        a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
                    })
                    .map(|other| (other.bounds().center(), low))
            });
            let Some((position, down)) = position else {
                let found =
                    self.update(cx, |window, _| window.try_find(target.to_owned()).is_some());
                assert!(found, "No element {target}");
                return;
            };
            positions.push(position);
            self.update(cx, |window, cx| {
                window.dispatch_event(
                    gpui_kit::ScrollWheelEvent {
                        position,
                        // A target above the middle of the window is above
                        // the visible part of the container.
                        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                            px(0.),
                            px(if down { -120. } else { 120. }),
                        )),
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
            });
            self.settle(cx);
        }
        let state = self.update(cx, |window, _| {
            window
                .try_find(target.to_owned())
                .map(|e| format!("bounds {:?}, visible {}", e.bounds(), e.visible()))
        });
        panic!("{target} did not scroll into view: {state:?}. Wheel positions: {positions:?}");
    }

    /// Moves the pointer over an element with a stable ID.
    pub fn hover(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        self.wait_for(cx, id.clone());
        self.update(cx, |window, cx| {
            let position = window.find(id).bounds().center();
            window.dispatch_event(
                MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Default::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
    }

    /// Moves the pointer over the element labelled exactly `text`, for
    /// controls that show on hover, like the close button of a tab.
    pub fn hover_labelled(&self, cx: &mut TestAppContext, text: &str) {
        self.wait_until(cx, text, Duration::from_secs(10), |window, _| {
            labelled(window, text).is_some()
        });
        self.update(cx, |window, cx| {
            let position = labelled(window, text).unwrap().bounds().center();
            window.dispatch_event(
                MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Default::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
    }

    /// Right-clicks the one element whose label starts with `prefix`.
    pub fn context_menu_starting(&self, cx: &mut TestAppContext, prefix: &str) {
        self.wait_until(cx, prefix, Duration::from_secs(10), |window, _| {
            labelled_starting(window, prefix).len() == 1
        });
        self.open_context_menu(cx, prefix, |window, cx| {
            if let Some(element) = labelled_starting(window, prefix).into_iter().next() {
                pointer_click(window, &element, MouseButton::Right, cx);
            }
        });
    }

    /// Clicks the first element whose label starts with `prefix`.
    pub fn click_starting(&self, cx: &mut TestAppContext, prefix: &str) {
        self.wait_until(cx, prefix, Duration::from_secs(10), |window, _| {
            !labelled_starting(window, prefix).is_empty()
        });
        self.update(cx, |window, cx| {
            let element = labelled_starting(window, prefix).remove(0);
            click_element(window, &element, cx);
        });
    }

    /// Closes the window, which saves and releases the workspace, and opens
    /// Qrow again on the same workspace directory.
    pub fn relaunch(self, cx: &mut TestAppContext) -> Self {
        let Self {
            window,
            credentials,
            _directory: directory,
            ..
        } = self;
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        let copy = MemoryCredentials::default();
        for (id, password) in credentials.passwords.lock().unwrap().iter() {
            copy.set_password(*id, password).unwrap();
        }
        let workspace = storage::load(&directory.path().join("workspace.json")).unwrap();
        Self::launch_in(cx, directory, workspace, copy)
    }

    /// Opens the submenu `parent` of the open menu and clicks its `item`.
    pub fn choose_in_submenu(&self, cx: &mut TestAppContext, parent: &str, item: &str) {
        self.wait_until(cx, parent, Duration::from_secs(10), |window, _| {
            menu_item(window, "popup-menu", parent).is_some()
        });
        self.update(cx, |window, cx| {
            let index = menu_item(window, "popup-menu", parent).unwrap();
            window.within("popup-menu").hover(index, cx);
        });
        self.choose(cx, "submenu", item);
    }

    /// Right-clicks `id` and waits for its context menu.
    pub fn context_menu(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        let what = format!("{id:?}");
        self.open_context_menu(cx, &what, |window, cx| window.right_click(id.clone(), cx));
    }

    /// Clicks the item labelled `item` in the open menu `scope`.
    pub fn choose(&self, cx: &mut TestAppContext, scope: &str, item: &str) {
        self.wait_until(
            cx,
            &format!("{item} in {scope}"),
            Duration::from_secs(10),
            |window, _| menu_item(window, scope, item).is_some(),
        );
        self.update(cx, |window, cx| {
            let index = menu_item(window, scope, item).unwrap();
            window.within(scope.to_owned()).click(index, cx);
        });
    }

    /// Clicks `id`, selects its text, and types `text` in its place. Masked
    /// inputs do not publish their value, so only unmasked values are checked.
    pub fn fill(&self, cx: &mut TestAppContext, id: &'static str, text: &str) {
        self.reveal(cx, &id.into());
        self.update(cx, |window, cx| {
            window.click(id, cx);
            window.press("secondary-a", cx);
            if text.is_empty() {
                window.press("backspace", cx);
            } else {
                window.input(text, cx);
            }
            let input = window.find(id);
            assert_eq!(input.focused(), Some(true), "{id} did not take focus");
            if let Some(value) = input.value() {
                assert_eq!(value, text, "{id} did not accept the text");
            }
        });
    }

    pub fn workspace_path(&self) -> &Path {
        &self.workspace
    }

    /// Replaces the SQL of the active tab by typing into the editor, and waits
    /// until Qrow saves it.
    pub fn type_sql(&self, cx: &mut TestAppContext, sql: &str) {
        self.click(cx, "sql-editor");
        self.update(cx, |window, cx| {
            // Finish the click's update before typing. Scoped input also
            // verifies that the editor, rather than the result, owns focus.
            let mut editor = window.within("sql-editor");
            editor.press("secondary-a", cx);
            editor.input(sql, cx);
        });
        self.wait_until(
            cx,
            "the typed SQL to be saved",
            Duration::from_secs(10),
            |_, _| self.saved().tabs.iter().any(|tab| tab.sql == sql),
        );
    }

    // Exercise the captured execution pipeline shared by export reruns.
    pub fn run_export(&self, cx: &mut TestAppContext) {
        self.dispatch(cx, qrow::ui::RunAndExport);
    }

    /// The workspace as Qrow last saved it.
    /// The text of the Activity of `profile`, as Copy All copies it with
    /// the filter that shows. Activity opens from the connection menu and
    /// closes again.
    pub fn activity(&self, cx: &mut TestAppContext, profile: Uuid) -> String {
        self.context_menu(cx, connection_row(profile));
        self.choose(cx, "popup-menu", "Show activity");
        self.wait_for(cx, "activity");
        let text = self.copy_activity(cx);
        self.press(cx, "escape");
        self.wait_gone(cx, "activity");
        text
    }

    /// The text that Copy All copies from the open Activity.
    pub fn copy_activity(&self, cx: &mut TestAppContext) -> String {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        self.click(cx, "activity-copy-all");
        self.settle(cx);
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    }

    pub fn saved(&self) -> Workspace {
        storage::load(&self.workspace).unwrap()
    }

    /// Waits until the saved workspace matches `predicate`. Qrow writes the
    /// workspace on a background thread, so a check right after an action
    /// can still read the previous file.
    pub fn wait_saved(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        predicate: impl Fn(&Workspace) -> bool,
    ) {
        self.wait_until(cx, what, Duration::from_secs(10), |_, _| {
            predicate(&self.saved())
        });
    }

    /// Polls `predicate` on fresh frames until it holds. Fails with the
    /// registered element paths after `timeout` of wall time.
    /// The status of the active tab, like "Complete" or
    /// "Error: Connection failed".
    pub fn status(&self, cx: &App) -> String {
        self.qrow
            .upgrade()
            .map(|qrow| qrow.read(cx).active_tab_status())
            .unwrap_or_default()
    }

    pub fn wait_until(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        timeout: Duration,
        mut predicate: impl FnMut(&mut Window, &mut App) -> bool,
    ) {
        self.record(format!("wait for {what} ({timeout:?})"));
        let deadline = Instant::now() + timeout;
        let mut last_poll = Instant::now();
        loop {
            // Bridge polling timers to elapsed wall time. Poll frequency must
            // not accelerate application timeouts while real I/O is pending.
            let now = Instant::now();
            cx.executor().advance_clock(now.duration_since(last_poll));
            last_poll = now;
            cx.run_until_parked();
            let ready = self.update(cx, |window, cx| {
                window.render_frame(cx);
                predicate(window, cx)
            });
            if ready {
                return;
            }
            if Instant::now() >= deadline {
                let labels = self.update(cx, |window, _| {
                    gpui_kit::base::test_support::snapshots(window)
                        .iter()
                        .filter_map(|element| element.label().map(str::to_owned))
                        .collect::<Vec<_>>()
                });
                // The status bar text is no labelled element. It names the
                // error that replaced the awaited state.
                let status = self.update(cx, |_, cx| self.status(cx));
                let saved = std::fs::read_to_string(&self.workspace).unwrap_or_default();
                let actions = self.actions.lock().unwrap();
                panic!(
                    "Timed out after {timeout:?} waiting for {what}.\nStatus: {status}\nActions: {actions:?}\nLabels: {labels:?}\nSaved workspace: {saved}"
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// A synthetic connection that no test connects to. It browses schemas on
/// request, so tests can show a cached schema tree.
pub fn offline_profile(name: &str) -> Profile {
    let mut profile = Profile {
        name: name.into(),
        host: "example.invalid".into(),
        port: 10009,
        username: "synthetic".into(),
        database: "default".into(),
        ..Profile::default()
    };
    profile.catalog.refresh = qrow::model::CatalogRefresh::Manual;
    profile
}

/// Presses the left button at `position` `count` times in a row, like a
/// double-click when `count` is 2.
pub fn press_at(window: &mut Window, position: Point<Pixels>, count: usize, cx: &mut App) {
    for click_count in 1..=count {
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count,
            }
            .to_platform_input(),
            cx,
        );
    }
    window.render_frame(cx);
}

impl TestApp {
    /// Expands or collapses a connection in the schema tree with the
    /// disclosure before its button. A click on the button selects it.
    pub fn toggle_connection(&self, cx: &mut TestAppContext, profile: Uuid) {
        let button = self.update(cx, |window, _| {
            window.find(connection_row(profile)).bounds()
        });
        self.update(cx, |window, cx| {
            press_at(
                window,
                point(button.left() - px(8.), button.center().y),
                1,
                cx,
            )
        });
    }
}

/// The element ID of the sidebar row of a connection.
pub fn connection_row(id: Uuid) -> ElementId {
    ElementId::Name(format!("profile-{id}").into())
}
