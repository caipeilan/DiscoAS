//! A small, independent window for the hand's Logo and controls.
use super::floating_window::{self, Completion, DRAG_POLL};
use super::geometry::{Canvas, Point, Rect, Surface};
use crate::settings::gui_setting::{GuiSetting, Skin};
use discoas_core::hand::{HandDiscoverySettings, HandSettings};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};
use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

const LABEL: &str = "hand-dock";
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub(super) generation: u64,
    pub(super) count: usize,
    pub(super) settings: HandSettings,
    pub(super) discovery_settings: HandDiscoverySettings,
    pub(super) discovery: Option<discoas_core::model::DiscoveryStateDto>,
    pub(super) gui: GuiSetting,
    pub(super) mystery_cover: String,
    pub(super) work_area: Rect,
    pub(super) work_areas: Vec<Rect>,
    pub(super) dock_point: Option<Point>,
    pub(super) expanded: bool,
}
#[derive(Clone)]
struct Layout {
    canvas: Canvas,
    logo_offset: Point,
    native_scale: f64,
}
#[derive(Clone, Serialize)]
pub struct Motion {
    generation: u64,
    point: Point,
    surface: Surface,
}
#[derive(Default)]
pub struct DockState {
    generation: AtomicU64,
    visible: AtomicBool,
    ready: AtomicBool,
    drag_generation: AtomicU64,
    snapshot: Mutex<Option<Snapshot>>,
    canvas: Mutex<Option<Canvas>>,
    preferred_point: Mutex<Option<Point>>,
    layout: Mutex<Option<Layout>>,
    bounds: Mutex<Option<(PhysicalPosition<i32>, PhysicalSize<u32>)>>,
    region: Mutex<Option<(u64, Vec<Rect>, Vec<Rect>)>>,
}

impl DockState {
    fn dragging(&self) -> bool {
        self.drag_generation.load(Ordering::Acquire) != 0
    }

    fn owns_drag(&self, generation: u64) -> bool {
        generation != 0
            && self.drag_generation.load(Ordering::Acquire) == generation
            && self.generation.load(Ordering::Acquire) == generation
            && self.visible.load(Ordering::Acquire)
    }
}

pub(super) use super::floating_window::show as show_window;

async fn create(app: &tauri::AppHandle) -> Result<(), String> {
    let hand = app
        .get_webview_window("hand")
        .ok_or("错误：手牌窗口不可用")?;
    let window = WebviewWindowBuilder::new(
        app,
        LABEL,
        WebviewUrl::App("index.html?view=hand-dock".into()),
    )
    .additional_browser_args(&super::rendering::browser_args(app))
    // Native ownership keeps the dock above cards across show, drag and hit-test
    // changes. Both remain independent top-level windows with separate visibility.
    .owner(&hand)
    .map_err(|_| "错误：无法设置手牌浮窗层级")?
    .title("DiscoAS · 手牌浮窗")
    .decorations(false)
    .transparent(true)
    .background_color(tauri::window::Color(0, 0, 0, 0))
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .focused(false)
    .focusable(false)
    .visible(false)
    .inner_size(100.0, 72.0)
    .build()
    .map_err(|_| "错误：手牌浮窗不可用")?;
    super::floating_window::install_confirmed(&window, true).await?;
    let motion_app = app.clone();
    window.on_window_event(move |event| {
        let state = motion_app.state::<DockState>();
        match event {
            tauri::WindowEvent::Moved(position) => {
                if let Some((origin, _)) = state.bounds.lock().unwrap().as_mut() {
                    *origin = *position;
                }
            }
            tauri::WindowEvent::Resized(size) => {
                if let Some((_, current)) = state.bounds.lock().unwrap().as_mut() {
                    *current = *size;
                }
            }
            _ => {}
        }
        match event {
            tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(layout) = state.layout.lock().unwrap().as_mut() {
                    layout.native_scale = *scale_factor;
                }
            }
            tauri::WindowEvent::Moved(position) => {
                let generation = state.drag_generation.load(Ordering::Acquire);
                if !state.owns_drag(generation) {
                    return;
                }
                let layout = state.layout.lock().unwrap().clone();
                if let Some(layout) = layout {
                    let point = layout.canvas.point(Point {
                        x: position.x as f64 + layout.logo_offset.x,
                        y: position.y as f64 + layout.logo_offset.y,
                    });
                    let origin = layout.canvas.point(Point {
                        x: position.x as f64,
                        y: position.y as f64,
                    });
                    let _ = motion_app.emit_to(
                        LABEL,
                        "hand-dock-moved",
                        Motion {
                            generation,
                            point,
                            surface: Surface {
                                left: origin.x,
                                top: origin.y,
                                width: 1.0,
                                height: 1.0,
                                scale: layout.canvas.scale / layout.native_scale,
                            },
                        },
                    );
                }
            }
            _ => {}
        }
    });
    let pointer_app = app.clone();
    tauri::async_runtime::spawn(async move {
        use windows_sys::Win32::{
            Foundation::POINT, UI::WindowsAndMessaging::GetPhysicalCursorPos,
        };
        let mut intercepting = true;
        loop {
            let state = pointer_app.state::<DockState>();
            let visible = state.visible.load(Ordering::Acquire);
            tokio::time::sleep(std::time::Duration::from_millis(if visible {
                16
            } else {
                200
            }))
            .await;
            if !visible {
                continue;
            }
            if state.dragging() {
                if !intercepting && super::floating_window::ignore_cursor(&window, false).is_ok() {
                    intercepting = true;
                }
                continue;
            }
            let Some((origin, _)) = *state.bounds.lock().unwrap() else {
                continue;
            };
            let mut cursor = POINT::default();
            if unsafe { GetPhysicalCursorPos(&mut cursor) == 0 } {
                continue;
            }
            let hit = state
                .region
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|(_, rects, _)| {
                    rects.iter().any(|rect| {
                        rect.contains((cursor.x - origin.x) as f64, (cursor.y - origin.y) as f64)
                    })
                });
            if hit != intercepting {
                if super::floating_window::ignore_cursor(&window, !hit).is_ok() {
                    intercepting = hit;
                }
            }
        }
    });
    Ok(())
}

pub(super) async fn sync(
    app: &tauri::AppHandle,
    mut snapshot: Snapshot,
    canvas: &Canvas,
) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_none() {
        create(app).await?;
    }
    let state = app.state::<DockState>();
    let previous_point = state
        .snapshot
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|s| s.dock_point);
    let previous_canvas = state.canvas.lock().unwrap().clone();
    {
        let mut preferred = state.preferred_point.lock().unwrap();
        if preferred.is_none() {
            *preferred = previous_point.zip(previous_canvas).map(|(point, old)| old.physical(point));
        }
    }
    snapshot.dock_point = saved_point(app, canvas, snapshot.gui.font_size);
    state
        .generation
        .store(snapshot.generation, Ordering::Release);
    state.visible.store(true, Ordering::Release);
    *state.canvas.lock().unwrap() = Some(canvas.clone());
    *state.snapshot.lock().unwrap() = Some(snapshot.clone());
    if state.ready.load(Ordering::Acquire) {
        let _ = app.emit_to(LABEL, "hand-dock-state-changed", snapshot);
    }
    Ok(())
}
pub(super) fn hide(app: &tauri::AppHandle, generation: u64) {
    let state = app.state::<DockState>();
    state.generation.store(generation, Ordering::Release);
    state.visible.store(false, Ordering::Release);
    state.drag_generation.store(0, Ordering::Release);
    let _ = app.emit_to(LABEL, "hand-dock-hide", generation);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        if app.state::<DockState>().generation.load(Ordering::Acquire) == generation {
            if let Some(window) = app.get_webview_window(LABEL) {
                let _ = show_window(&window, false);
            }
        }
    });
}
pub(super) fn moved(app: &tauri::AppHandle, generation: u64, point: Point) {
    let state = app.state::<DockState>();
    if state.generation.load(Ordering::Acquire) != generation {
        return;
    }
    let changed = {
        let mut current = state.snapshot.lock().unwrap();
        current.as_mut().map(|s| {
            s.dock_point = Some(point);
            ()
        })
    };
    if changed.is_some() {
        let _ = app.emit_to(
            LABEL,
            "hand-dock-position-changed",
            serde_json::json!({"generation":generation,"point":point}),
        );
    }
}

pub(super) fn current_generation(app: &tauri::AppHandle, generation: u64) -> bool {
    let state = app.state::<DockState>();
    state.visible.load(Ordering::Acquire) && state.generation.load(Ordering::Acquire) == generation
        && state.snapshot.lock().unwrap().as_ref().is_some_and(|s| s.expanded)
}

#[tauri::command]
pub fn hand_dock_ready(app: tauri::AppHandle) -> Option<Snapshot> {
    let state = app.state::<DockState>();
    state.ready.store(true, Ordering::Release);
    let snapshot = state
        .visible
        .load(Ordering::Acquire)
        .then(|| state.snapshot.lock().unwrap().clone())
        .flatten();
    snapshot
}
pub(super) fn console_snapshot(app: &tauri::AppHandle) -> serde_json::Value {
    let state = app.state::<DockState>();
    let snapshot = state.snapshot.lock().unwrap().clone();
    serde_json::json!({"visible":state.visible.load(Ordering::Acquire),"snapshot":snapshot})
}
pub(super) async fn console_position(app: &tauri::AppHandle, point: Point) -> Result<(), String> {
    if !point.x.is_finite() || !point.y.is_finite() {
        return Err("浮窗坐标应为有限数值。".into());
    }
    let generation = app.state::<DockState>().generation.load(Ordering::Acquire);
    position_hand_dock(app.clone(), generation, point, None).await?;
    save_hand_dock(app.clone(), generation, point).await
}
#[tauri::command]
pub async fn position_hand_dock(
    app: tauri::AppHandle,
    generation: u64,
    point: Point,
    width: Option<f64>,
) -> Result<Surface, String> {
    let state = app.state::<DockState>();
    if state.generation.load(Ordering::Acquire) != generation
        || !state.visible.load(Ordering::Acquire)
    {
        return Err("错误：手牌已关闭".into());
    }
    let canvas = state
        .canvas
        .lock()
        .unwrap()
        .clone()
        .ok_or("错误：手牌浮窗不可用")?;
    let gui = state
        .snapshot
        .lock()
        .unwrap()
        .as_ref()
        .ok_or("错误：手牌已关闭")?
        .gui
        .clone();
    let font_size = gui.font_size;
    let window = app
        .get_webview_window(LABEL)
        .ok_or("错误：手牌浮窗不可用")?;
    // Reserve both directions and the playlist panel before it can open.
    let diameter = 44.0 * font_size / 14.0;
    let width = width.unwrap_or_else(|| {
        if gui.skin == Skin::Classic {
            diameter * 4.5
        } else {
            // The console path has no measured width from the webview.
            diameter * 8.0
        }
    });
    if !width.is_finite() || width < diameter {
        return Err("错误：浮窗宽度无效".into());
    }
    let center = canvas.physical(point);
    let (origin, size) = dock_surface_geometry(center, canvas.scale, width, diameter, &gui);
    let native_scale = window
        .scale_factor()
        .map_err(|_| "错误：无法读取显示器信息")?;
    let resized = state
        .bounds
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|(_, old)| *old != size)
        || state
            .layout
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|old| old.native_scale != native_scale);
    *state.layout.lock().unwrap() = Some(Layout {
        canvas: canvas.clone(),
        logo_offset: Point {
            x: center.x - origin.x as f64,
            y: center.y - origin.y as f64,
        },
        native_scale,
    });
    super::floating_window::place_confirmed(&window, origin, size).await?;
    *state.bounds.lock().unwrap() = Some((origin, size));
    let surface = canvas.surface(&window)?;
    if let Some(layout) = state.layout.lock().unwrap().as_mut() {
        layout.native_scale = canvas.scale / surface.scale;
    }
    if let Some(snapshot) = state.snapshot.lock().unwrap().as_mut() {
        snapshot.dock_point = Some(point);
    }
    if resized {
        *state.region.lock().unwrap() = None;
    }
    Ok(surface)
}

fn dock_surface_geometry(
    center: Point,
    scale: f64,
    width: f64,
    diameter: f64,
    gui: &GuiSetting,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let width = width.max(diameter * 7.5);
    let classic_half_width = width - diameter / 2.0 + 14.0;
    let gap = diameter * 3.5 / 11.0;
    let playback = diameter.max(diameter * (gui.playback_cover_scale + 0.5)) + gap;
    let vertical_padding = playback.max(diameter * 3.0) + diameter * 5.5 + gap + 14.0;
    let half_height = (diameter / 2.0 + vertical_padding) * scale;
    if gui.skin == Skin::Classic {
        let half_width = classic_half_width * scale;
        return (
            PhysicalPosition::new(
                (center.x - half_width).floor() as i32,
                (center.y - half_height).floor() as i32,
            ),
            PhysicalSize::new(
                (classic_half_width * 2.0 * scale).ceil() as u32,
                ((diameter + vertical_padding * 2.0) * scale).ceil() as u32,
            ),
        );
    }

    // At a work-area edge the playback bar can reach a whole bar width from
    // the Logo center. Cover the 6px paper edge with room for pixel rounding.
    const SKIN_FRAME_PADDING: f64 = 8.0;
    let half_width = classic_half_width.max(width + SKIN_FRAME_PADDING) * scale;
    super::geometry::drawing_surface_geometry(
        Point {
            x: center.x - half_width,
            y: center.y - half_height,
        },
        Point {
            x: center.x + half_width,
            y: center.y + half_height,
        },
        None,
    )
}

#[tauri::command]
pub async fn set_hand_dock_hit_regions(
    app: tauri::AppHandle,
    generation: u64,
    rects: Vec<Rect>,
    drawing_rects: Option<Vec<Rect>>,
) -> Result<(), String> {
    let state = app.state::<DockState>();
    if state.dragging() {
        return Ok(());
    }
    if state.generation.load(Ordering::Acquire) != generation
        || !state.visible.load(Ordering::Acquire)
    {
        return Ok(());
    }
    let window = app
        .get_webview_window(LABEL)
        .ok_or("错误：手牌浮窗不可用")?;
    let scale = window
        .scale_factor()
        .map_err(|_| "错误：无法读取显示器信息")?;
    let physical: Vec<_> = rects
        .iter()
        .map(|r| Rect {
            left: (r.left * scale).floor(),
            top: (r.top * scale).floor(),
            width: (r.width * scale).ceil(),
            height: (r.height * scale).ceil(),
        })
        .collect();
    let mut region = state.region.lock().unwrap();
    if state.dragging() {
        return Ok(());
    }
    let drawing = drawing_rects.unwrap_or_else(|| rects.clone());
    if region.as_ref().is_none_or(|(old_generation, _, old_drawing)| {
        *old_generation != generation || old_drawing != &drawing
    }) {
        super::geometry::apply_regions(&window, &drawing, false)?;
    }
    *region = Some((generation, physical, drawing));
    drop(region);
    if !window.is_visible().map_err(|_| "错误：手牌浮窗不可用")? {
        show_window(&window, true)?;
        super::floating_window::raise_discovery(&app);
    }
    Ok(())
}
#[tauri::command]
pub async fn begin_hand_dock_drag(
    app: tauri::AppHandle,
    generation: u64,
    cursor: Option<Point>,
) -> Result<Point, String> {
    use tokio::sync::oneshot::error::TryRecvError;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetPhysicalCursorPos};
    let state = app.state::<DockState>();
    if state.generation.load(Ordering::Acquire) != generation
        || !state.visible.load(Ordering::Acquire)
    {
        return Err("错误：手牌已关闭".into());
    }
    let window = app
        .get_webview_window(LABEL)
        .ok_or("错误：手牌浮窗不可用")?;
    let origin = window
        .inner_position()
        .map_err(|_| "错误：无法定位手牌浮窗")?;
    let hwnd = window.hwnd().map_err(|_| "错误：手牌浮窗不可用")?.0 as isize;
    let mut start = POINT::default();
    if unsafe { GetPhysicalCursorPos(&mut start) } == 0 {
        return Err("错误：无法读取指针位置".into());
    }
    if let Some(cursor) = cursor {
        if !cursor.x.is_finite() || !cursor.y.is_finite() {
            return Err("错误：浮窗坐标无效".into());
        }
        let layout = state
            .layout
            .lock()
            .unwrap()
            .clone()
            .ok_or("错误：手牌浮窗不可用")?;
        let physical = layout.canvas.physical(cursor);
        start = POINT {
            x: physical.x.round() as i32,
            y: physical.y.round() as i32,
        };
    }
    {
        let mut region = state.region.lock().unwrap();
        if state.dragging()
            || state.generation.load(Ordering::Acquire) != generation
            || !state.visible.load(Ordering::Acquire)
        {
            return Err("错误：手牌浮窗不可用".into());
        }
        super::geometry::apply_regions(&window, &[], true)?;
        *region = None;
        state.drag_generation.store(generation, Ordering::Release);
    }
    // Windows constrains native caption drags by the transparent window bounds.
    // Follow physical pointer deltas so the visible toolbar can reach the top.
    let submit_move = |position| {
        floating_window::dispatch(&window, move |window| {
            if !window.state::<DockState>().owns_drag(generation) {
                return Err("错误：手牌已关闭".into());
            }
            floating_window::move_only(hwnd, position)
        })
    };
    let result: Result<(), String> = async {
        let mut pending: Option<Completion> = None;
        let mut sent = origin;
        let mut target = origin;
        loop {
            if !state.owns_drag(generation) {
                return Err("错误：手牌已关闭".into());
            }
            let mut cursor = POINT::default();
            let sampled = unsafe { GetPhysicalCursorPos(&mut cursor) } != 0;
            if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } >= 0 {
                // Finish at the last held point, even if the cursor has moved since release.
                if let Some(completion) = pending {
                    completion.await.map_err(|_| "错误：手牌浮窗不可用")??;
                }
                if target != sent {
                    submit_move(target)?.await.map_err(|_| "错误：手牌浮窗不可用")??;
                }
                return Ok(());
            }
            if sampled {
                target = PhysicalPosition::new(
                    origin.x.saturating_add(cursor.x.saturating_sub(start.x)),
                    origin.y.saturating_add(cursor.y.saturating_sub(start.y)),
                );
            }
            if let Some(completion) = pending.as_mut() {
                match completion.try_recv() {
                    Ok(result) => {
                        result?;
                        pending = None;
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Closed) => return Err("错误：手牌浮窗不可用".into()),
                }
            }
            // At most one move is in the UI queue. The next tick uses the latest cursor.
            if pending.is_none() && target != sent {
                pending = Some(submit_move(target)?);
                sent = target;
            }
            tokio::time::sleep(DRAG_POLL).await;
        }
    }
    .await;
    let owned = state.owns_drag(generation);
    let _ = state
        .drag_generation
        .compare_exchange(generation, 0, Ordering::AcqRel, Ordering::Acquire);
    result?;
    if !owned {
        return Err("错误：手牌已关闭".into());
    }
    let origin = window
        .inner_position()
        .map_err(|_| "错误：无法定位手牌浮窗")?;
    let layout = state
        .layout
        .lock()
        .unwrap()
        .clone()
        .ok_or("错误：手牌浮窗不可用")?;
    Ok(layout.canvas.point(Point {
        x: origin.x as f64 + layout.logo_offset.x,
        y: origin.y as f64 + layout.logo_offset.y,
    }))
}

fn dock_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(crate::paths::user_data_dir(app)
        .map_err(|e| e.to_string())?
        .join("hand/dock.json"))
}
pub(super) fn saved_point(app: &tauri::AppHandle, canvas: &Canvas, font_size: f64) -> Option<Point> {
    let state = app.state::<DockState>();
    let mut preferred = state.preferred_point.lock().unwrap();
    let physical = if let Some(point) = *preferred { point } else {
        let path = dock_path(app).ok()?;
        let point = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        *preferred = Some(point);
        point
    };
    let point = canvas.point(physical);
    Some(visible_point(canvas, point, 22.0 * font_size / 14.0 + 14.0))
}
fn visible_point(canvas: &Canvas, point: Point, radius: f64) -> Point {
    if canvas.work_areas.iter().chain(std::iter::once(&canvas.work_area)).any(|area| area.contains(point.x, point.y)) {
        return point;
    }
    let area = canvas.work_area;
    let inset = radius.min(area.width / 2.0).min(area.height / 2.0);
    Point {
        x: point.x.clamp(area.left + inset, area.left + area.width - inset),
        y: point.y.clamp(area.top + inset, area.top + area.height - inset),
    }
}

#[tauri::command]
pub async fn save_hand_dock(
    app: tauri::AppHandle,
    generation: u64,
    point: Point,
) -> Result<(), String> {
    let state = app.state::<DockState>();
    if state.generation.load(Ordering::Acquire) != generation {
        return Ok(());
    }
    let canvas = state
        .canvas
        .lock()
        .unwrap()
        .clone()
        .ok_or("错误：手牌窗口不可用")?;
    let path = dock_path(&app)?;
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&canvas.physical(point)).map_err(|e| e.to_string())?;
    discoas_core::storage::atomic_write(&path, &bytes).map_err(|e| e.to_string())?;
    *state.preferred_point.lock().unwrap() = Some(canvas.physical(point));
    if let Some(snapshot) = state.snapshot.lock().unwrap().as_mut() {
        snapshot.dock_point = Some(point);
    }
    moved(&app, generation, point);
    Ok(())
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn skinned_playback_keeps_its_paper_edge_when_clamped_to_either_side() {
        let center = Point {
            x: -100.25,
            y: 200.375,
        };
        for diameter in [44.0, 66.0] {
            let width = diameter * 8.0;
            for playback_cover_scale in [0.5, 1.0, 2.0] {
                let classic = GuiSetting {
                    playback_cover_scale,
                    ..GuiSetting::default()
                };
                for scale in [1.0, 1.25, 1.75, 2.0] {
                    let (origin, size) =
                        dock_surface_geometry(center, scale, width, diameter, &classic);
                    let classic_half_width = width - diameter / 2.0 + 14.0;
                    assert_eq!(
                        origin.x,
                        (center.x - classic_half_width * scale).floor() as i32
                    );
                    assert_eq!(size.width, (classic_half_width * 2.0 * scale).ceil() as u32);
                    // A snapped Logo is eight pixels inside the work area.
                    let snapped_paper_end = center.x + (width - 8.0 + 4.0) * scale;
                    assert!((f64::from(origin.x) + f64::from(size.width)) < snapped_paper_end);

                    let playback_height = diameter.max(diameter * (playback_cover_scale + 0.5));
                    for (skin, frame_outset) in [(Skin::CurryUdon, 4.0), (Skin::Indigestion, 6.0)] {
                        let gui = GuiSetting {
                            skin,
                            ..classic.clone()
                        };
                        let (origin, size) =
                            dock_surface_geometry(center, scale, width, diameter, &gui);
                        let paper_x = (width + frame_outset) * scale;
                        let paper_y =
                            (diameter / 2.0 + diameter * 3.5 / 11.0 + playback_height + frame_outset)
                                * scale;
                        assert!(f64::from(origin.x) <= center.x - paper_x);
                        assert!(f64::from(origin.x) + f64::from(size.width) >= center.x + paper_x);
                        assert!(f64::from(origin.y) <= center.y - paper_y);
                        assert!(f64::from(origin.y) + f64::from(size.height) >= center.y + paper_y);
                        // Fractional centers need each physical edge rounded outward.
                        let draw_x = (width + 8.0) * scale;
                        assert_eq!(f64::from(origin.x), (center.x - draw_x).floor());
                        assert_eq!(
                            f64::from(origin.x) + f64::from(size.width),
                            (center.x + draw_x).ceil()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reduced_resolution_keeps_the_whole_logo_visible_without_losing_its_desktop_anchor() {
        let desktop = Canvas { origin: PhysicalPosition::new(0,0), size: PhysicalSize::new(3620,2036), scale: 1.75,
            work_area: Rect { left:0.0,top:0.0,width:2068.5714285714284,height:1115.4285714285713 }, work_areas: vec![] };
        let smaller = Canvas { origin: desktop.origin, size: PhysicalSize::new(1920,1080), scale:1.0,
            work_area:Rect {left:0.0,top:0.0,width:1920.0,height:1032.0},work_areas:vec![] };
        let preferred = Point { x:1925.0,y:1487.5 };
        let limited = visible_point(&smaller,smaller.point(preferred),36.0);
        assert_eq!((limited.x,limited.y),(1884.0,996.0));
        let restored = visible_point(&desktop,desktop.point(preferred),36.0);
        assert_eq!((restored.x,restored.y),(1100.0,850.0));
        let edge = visible_point(&smaller,Point{x:8.0,y:200.0},36.0);
        assert_eq!((edge.x,edge.y),(8.0,200.0));
    }
}

pub(super) fn dragging(app: &tauri::AppHandle) -> bool {
    app.state::<DockState>().dragging()
}
