use anyhow::Result;
use async_channel::Receiver;
use gpui::{App, Global};
use std::sync::Arc;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuEventHandler, MenuItem, PredefinedMenuItem},
};

pub enum Action {
    Open,
    Quit,
}

struct Tray {
    _icon: TrayIcon,
    previous_handler: Option<MenuEventHandler>,
}

impl Global for Tray {}

impl Drop for Tray {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(self.previous_handler.take());
    }
}

pub fn start(cx: &mut App) -> Result<Receiver<Action>> {
    let open = MenuItem::new("Open Scrapdeck", true, None);
    let quit = MenuItem::new("Quit Scrapdeck", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit])?;
    let builder = TrayIconBuilder::new()
        .with_tooltip("Scrapdeck")
        .with_menu(Box::new(menu));
    #[cfg(target_os = "linux")]
    let builder = builder.with_title("Scrapdeck");
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon()?);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon()?);
    let icon = builder.build()?;

    let open_id = open.id().clone();
    let quit_id = quit.id().clone();
    let (sender, receiver) = async_channel::unbounded();
    let previous_handler = MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        if event.id == open_id {
            let _ = sender.try_send(Action::Open);
        } else if event.id == quit_id {
            let _ = sender.try_send(Action::Quit);
        }
    })));
    cx.set_global(Tray {
        _icon: icon,
        previous_handler,
    });
    Ok(receiver)
}

fn icon() -> Result<Icon> {
    let logo = image::load_from_memory_with_format(
        include_bytes!("../logo.png"),
        image::ImageFormat::Png,
    )?;
    #[cfg(target_os = "macos")]
    let logo = {
        // Keep the three notes as the template mask. Skip the dark badge and outer margin.
        let (w, h) = (logo.width(), logo.height());
        let mut notes = logo
            .crop_imm(w / 5, h / 5, w * 3 / 5, h * 3 / 5)
            .into_rgba8();
        for pixel in notes.pixels_mut() {
            let brightest = pixel[0].max(pixel[1]).max(pixel[2]);
            let mask = brightest.saturating_sub(96).saturating_mul(2);
            *pixel = image::Rgba([0, 0, 0, pixel[3].min(mask)]);
        }
        image::DynamicImage::ImageRgba8(notes)
    };
    let rgba = logo
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Ok(Icon::from_rgba(rgba.into_raw(), 32, 32)?)
}
