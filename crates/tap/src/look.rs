//! The user's accent colour. The theme comes from the taskbar itself.

use std::sync::{Mutex, PoisonError};

use deskgrid_core::colour::Rgb;
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    core::{IInspectable, Result},
};

use crate::{
    guard::{Alive, guard},
    watcher,
};

/// The shades that Windows uses on a dark and on a light background, here of its standard blue.
static ACCENT: Mutex<(Rgb, Rgb)> = Mutex::new((Rgb(0x4c, 0xc2, 0xff), Rgb(0x00, 0x5f, 0xb8)));

pub fn accent(light: bool) -> Rgb {
    let accent = ACCENT.lock().unwrap_or_else(PoisonError::into_inner);
    if light { accent.1 } else { accent.0 }
}

/// Keeps [`accent`] up to date as long as it lives.
pub struct AccentWatch {
    settings: UISettings,
    token: i64,
}

impl AccentWatch {
    pub fn start() -> Result<Self> {
        let settings = UISettings::new()?;
        read(&settings)?;
        let alive = Alive::new();
        let token = settings.ColorValuesChanged(
            &TypedEventHandler::<UISettings, IInspectable>::new(move |settings, _| {
                let _alive = &alive;
                guard("ColorValuesChanged", || {
                    read(settings.ok()?)?;
                    watcher::refresh_trays();
                    Ok(())
                });
                Ok(())
            }),
        )?;
        Ok(Self { settings, token })
    }
}

impl Drop for AccentWatch {
    fn drop(&mut self) {
        let _ = self.settings.RemoveColorValuesChanged(self.token);
    }
}

fn read(settings: &UISettings) -> Result<()> {
    let get = |kind| {
        let c = settings.GetColorValue(kind)?;
        Result::Ok(Rgb(c.R, c.G, c.B))
    };
    let colours = (
        get(UIColorType::AccentLight2)?,
        get(UIColorType::AccentDark1)?,
    );
    *ACCENT.lock().unwrap_or_else(PoisonError::into_inner) = colours;
    Ok(())
}
