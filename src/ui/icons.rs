//! Lucide icons bundled with the app, and buttons that show them.

use gpui::*;
use gpui_component::Icon;
pub(super) use gpui_kit_assets::IconName;
use std::borrow::Cow;

gpui_kit_assets::icon_assets!(
    Extra,
    [
        ClipboardList,
        ClipboardPaste,
        CircleDot,
        Download,
        Hand,
        Image,
        Clock,
        Timeline,
        Link,
        MessageSquare,
        Paperclip,
        ScanSearch,
        SquarePen,
        StickyNote,
        Trash,
        X,
    ]
);

/// Icons used by the app, then the defaults GPUI Component relies on.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Extra.list(path)?;
        paths.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(paths)
    }
}

/// [`super::button`] with a leading icon.
pub(super) fn icon_button(
    cx: &App,
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    super::button_frame(cx, id, primary)
        .flex()
        .items_center()
        .gap_1p5()
        .child(Icon::new(icon).size_4())
        .child(label.into())
}

/// A compact button that shows only an icon.
pub(super) fn bare_icon_button(
    cx: &App,
    id: impl Into<ElementId>,
    icon: IconName,
    primary: bool,
) -> Stateful<Div> {
    super::button_frame(cx, id, primary)
        .flex()
        .items_center()
        .justify_center()
        .px_1p5()
        .child(Icon::new(icon).size_4())
}
