//! The connected monitors, numbered the way ffmpeg's ddagrab counts them.
use std::collections::HashMap;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// DXGI output index on the first graphics card.
    pub index: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub hz: Option<u32>,
    pub main: bool,
}

fn text(wide: &[u16]) -> String {
    let len = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len]).trim().to_owned()
}

pub fn list() -> Vec<Monitor> {
    let details = details();
    let mut out = vec![];
    unsafe {
        let Ok(card) = CreateDXGIFactory1::<IDXGIFactory1>().and_then(|f| f.EnumAdapters(0)) else {
            return out;
        };
        let mut index = 0;
        while let Ok(d) = card.EnumOutputs(index).and_then(|o| o.GetDesc()) {
            let r = d.DesktopCoordinates;
            let (name, hz) = details
                .get(&text(&d.DeviceName))
                .cloned()
                .unwrap_or_default();
            out.push(Monitor {
                index,
                name: if name.is_empty() {
                    format!("Monitor {}", index + 1)
                } else {
                    name
                },
                x: r.left,
                y: r.top,
                width: (r.right - r.left).max(1),
                height: (r.bottom - r.top).max(1),
                hz,
                // Windows puts the main monitor at the origin.
                main: (r.left, r.top) == (0, 0),
            });
            index += 1;
        }
    }
    out
}

/// Device name such as `\\.\DISPLAY1` -> (model name, refresh rate).
fn details() -> HashMap<String, (String, Option<u32>)> {
    let mut out = HashMap::new();
    unsafe {
        let (mut np, mut nm) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return out;
        }
        for p in &paths[..np as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = size_of_val(&source) as u32;
            source.header.adapterId = p.sourceInfo.adapterId;
            source.header.id = p.sourceInfo.id;
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = size_of_val(&target) as u32;
            target.header.adapterId = p.targetInfo.adapterId;
            target.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            let name = if DisplayConfigGetDeviceInfo(&mut target.header) == 0 {
                text(&target.monitorFriendlyDeviceName)
            } else {
                String::new()
            };
            let rate = p.targetInfo.refreshRate;
            let hz = (rate.Denominator > 0)
                .then(|| (rate.Numerator as f64 / rate.Denominator as f64).round() as u32);
            out.insert(text(&source.viewGdiDeviceName), (name, hz));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_connected_monitors() {
        let all = list();
        println!("{all:#?}");
        // Build machines without a screen have none.
        assert!(all.is_empty() || all.iter().filter(|m| m.main).count() <= 1);
        assert!(all.iter().all(|m| !m.name.is_empty()));
    }
}
