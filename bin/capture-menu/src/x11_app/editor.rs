//! Screenshot region selection and arrow-pointer annotation editor loops.

use x11_overlay::geom::Rect;
use x11_overlay::x11::OverlayWindow;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::KeyButMask;

use crate::annotate::{
    ARROW_PALETTE, Arrow, DEFAULT_ARROW_THICKNESS, MAX_ARROW_THICKNESS, MIN_ARROW_THICKNESS,
    encode_annotated_region_png, render_annotated_region_rgba,
};
use crate::render::{EditorAction, EditorToolbarLayout, OverlayCanvas};

use super::{
    AppOptions, DragBoxState, XK_1, XK_5, XK_BACKSPACE, XK_BRACKETLEFT, XK_BRACKETRIGHT, XK_C,
    XK_C_UPPER, XK_EQUAL, XK_ESCAPE, XK_F, XK_F_UPPER, XK_KP_1, XK_KP_5, XK_KP_ADD, XK_KP_ENTER,
    XK_KP_SUBTRACT, XK_MINUS, XK_PLUS, XK_R, XK_R_UPPER, XK_RETURN, XK_S, XK_S_UPPER, XK_SPACE,
    XK_U, XK_U_UPPER, XK_Y, XK_Y_UPPER, XK_Z, XK_Z_UPPER, finish_screenshot_copy,
    finish_screenshot_save,
};

enum EditorOutcome {
    Cancelled,
    Reselect,
    Copy { region: Rect, arrows: Vec<Arrow> },
    Save { region: Rect, arrows: Vec<Arrow> },
}

struct EditorState {
    sel: Rect,
    mon: Rect,
    arrows: Vec<Arrow>,
    redo_stack: Vec<Arrow>,
    color_idx: usize,
    thickness: i32,
    toolbar: EditorToolbarLayout,
    hovered: Option<EditorAction>,
    active_start: Option<(i32, i32)>,
    active_arrow: Option<Arrow>,
    prev_active_bounds: Rect,
}

impl EditorState {
    fn new(canvas: &mut OverlayCanvas, sel: Rect, mon: Rect) -> Self {
        let thickness = DEFAULT_ARROW_THICKNESS;
        let toolbar = canvas.compute_editor_toolbar(sel, mon, thickness);
        Self {
            sel,
            mon,
            arrows: Vec::new(),
            redo_stack: Vec::new(),
            color_idx: 0,
            thickness,
            toolbar,
            hovered: None,
            active_start: None,
            active_arrow: None,
            prev_active_bounds: Rect::default(),
        }
    }

    fn clamp_to_sel(&self, px: i32, py: i32) -> (i32, i32) {
        let ex = px.clamp(self.sel.x, (self.sel.right() - 1).max(self.sel.x));
        let ey = py.clamp(self.sel.y, (self.sel.bottom() - 1).max(self.sel.y));
        (ex, ey)
    }

    fn current_color(&self) -> (u8, u8, u8) {
        ARROW_PALETTE[self.color_idx]
    }

    fn cycle_color(&mut self) -> Rect {
        self.color_idx = (self.color_idx + 1) % ARROW_PALETTE.len();
        self.toolbar.bounds
    }

    fn set_color(&mut self, idx: usize) -> Rect {
        if idx != self.color_idx && idx < ARROW_PALETTE.len() {
            self.color_idx = idx;
            self.toolbar.bounds
        } else {
            Rect::default()
        }
    }

    fn adjust_thickness(&mut self, canvas: &mut OverlayCanvas, delta: i32) -> Rect {
        let next = (self.thickness + delta).clamp(MIN_ARROW_THICKNESS, MAX_ARROW_THICKNESS);
        if next == self.thickness {
            return Rect::default();
        }
        self.thickness = next;
        let old_tb = self.toolbar.bounds;
        self.toolbar = canvas.compute_editor_toolbar(self.sel, self.mon, self.thickness);
        old_tb.union(self.toolbar.bounds)
    }

    fn undo(&mut self, canvas: &mut OverlayCanvas) -> Rect {
        let Some(popped) = self.arrows.pop() else {
            return Rect::default();
        };
        let old_badge = canvas.region_badge_rect(self.sel, self.arrows.len() + 1);
        let new_badge = canvas.region_badge_rect(self.sel, self.arrows.len());
        self.redo_stack.push(popped);
        popped
            .bounding_rect()
            .expand(2)
            .union(old_badge)
            .union(new_badge)
            .union(self.toolbar.bounds)
    }

    fn redo(&mut self, canvas: &mut OverlayCanvas) -> Rect {
        let Some(restored) = self.redo_stack.pop() else {
            return Rect::default();
        };
        let old_badge = canvas.region_badge_rect(self.sel, self.arrows.len());
        self.arrows.push(restored);
        let new_badge = canvas.region_badge_rect(self.sel, self.arrows.len());
        restored
            .bounding_rect()
            .expand(2)
            .union(old_badge)
            .union(new_badge)
            .union(self.toolbar.bounds)
    }

    fn cancel_active_drag(&mut self) -> Option<Rect> {
        self.active_start.take()?;
        self.active_arrow = None;
        let dirty = self.prev_active_bounds.expand(2);
        self.prev_active_bounds = Rect::default();
        Some(dirty)
    }

    fn commit_arrow(&mut self, px: i32, py: i32, canvas: &mut OverlayCanvas) -> Rect {
        let Some((sx, sy)) = self.active_start.take() else {
            return Rect::default();
        };
        let end = self.clamp_to_sel(px, py);
        let cand = Arrow::new((sx, sy), end, self.current_color(), self.thickness);
        let dirty = if cand.is_valid() {
            let old_badge = canvas.region_badge_rect(self.sel, self.arrows.len());
            self.arrows.push(cand);
            self.redo_stack.clear();
            let new_badge = canvas.region_badge_rect(self.sel, self.arrows.len());
            self.prev_active_bounds
                .union(cand.bounding_rect())
                .expand(2)
                .union(old_badge)
                .union(new_badge)
                .union(self.toolbar.bounds)
        } else {
            self.prev_active_bounds.expand(2)
        };
        self.active_arrow = None;
        self.prev_active_bounds = Rect::default();
        dirty
    }

    fn composite_and_blit(
        &self,
        overlay: &mut OverlayWindow<'_>,
        canvas: &mut OverlayCanvas,
        dirty: Rect,
    ) -> Result<(), String> {
        let actual = canvas.composite_editor(
            dirty,
            self.sel,
            &self.arrows,
            self.active_arrow,
            self.current_color(),
            self.thickness,
            &self.toolbar,
            self.hovered,
        );
        overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, actual)?;
        overlay.flush()
    }
}

/// Built-in screenshot flow: select region -> annotate with arrow pointers by default -> Copy/Save PNG.
pub(super) fn run_screenshot_flow(
    mut overlay: OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    mon: Rect,
    initial_region: Option<Rect>,
    opts: &AppOptions,
) -> Result<(), String> {
    let mut pending_region = initial_region;
    loop {
        let sel = match pending_region.take() {
            Some(r) => r,
            None => match run_region_select_loop(&mut overlay, canvas, mon)? {
                Some(RegionSelect::Region(r)) => r,
                Some(RegionSelect::CopyFull) => {
                    return copy_full_screen(overlay, canvas, mon, opts);
                }
                None => {
                    overlay.close();
                    return Ok(());
                }
            },
        };

        match run_editor_loop(&mut overlay, canvas, sel, mon)? {
            EditorOutcome::Cancelled => {
                overlay.close();
                return Ok(());
            }
            EditorOutcome::Reselect => continue,
            EditorOutcome::Copy { region, arrows } => {
                let (rw, rh, rgba) = render_annotated_region_rgba(
                    &canvas.base_bgra,
                    canvas.width,
                    canvas.height,
                    region,
                    &arrows,
                )?;
                overlay.close();
                return finish_screenshot_copy(rw, rh, rgba, region, arrows.len(), opts);
            }
            EditorOutcome::Save { region, arrows } => {
                let png_bytes = encode_annotated_region_png(
                    &canvas.base_bgra,
                    canvas.width,
                    canvas.height,
                    region,
                    &arrows,
                )?;
                overlay.close();
                return finish_screenshot_save(&png_bytes, region, arrows.len(), opts);
            }
        }
    }
}

enum RegionSelect {
    Region(Rect),
    CopyFull,
}

/// Copy the whole monitor to the clipboard without annotation and exit.
pub(super) fn copy_full_screen(
    overlay: OverlayWindow<'_>,
    canvas: &OverlayCanvas,
    mon: Rect,
    opts: &AppOptions,
) -> Result<(), String> {
    let region = mon.clamp(canvas.width as i32, canvas.height as i32);
    let (rw, rh, rgba) =
        render_annotated_region_rgba(&canvas.base_bgra, canvas.width, canvas.height, region, &[])?;
    overlay.close();
    finish_screenshot_copy(rw, rh, rgba, region, 0, opts)
}

/// Standalone drag-to-select-region loop (entered from `Screenshot` pill, `--screenshot`, or `Reselect`).
fn run_region_select_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    mon: Rect,
) -> Result<Option<RegionSelect>, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    overlay.set_cursor(overlay.crosshair_cursor);
    canvas.render_region_select_hint(mon);
    overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, full)?;
    overlay.flush()?;

    let mut drag = DragBoxState::default();

    loop {
        let events = overlay.drain_events()?;
        let mut dirty = Rect::default();
        let mut full_drag_transition = false;

        for ev in events {
            match ev {
                Event::Expose(e) if e.count == 0 => {
                    dirty = full;
                }
                Event::MotionNotify(e) => {
                    if drag.is_armed() {
                        let (entered, d) =
                            drag.update_motion(e.event_x as i32, e.event_y as i32, canvas);
                        full_drag_transition |= entered;
                        dirty = dirty.union(d);
                    }
                }
                Event::ButtonPress(e) => {
                    if e.detail == 1 {
                        drag.start(e.event_x as i32, e.event_y as i32);
                    } else if e.detail == 3 {
                        return Ok(None);
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1 && drag.is_armed() {
                        if let Some(final_rect) = drag.finish(
                            e.event_x as i32,
                            e.event_y as i32,
                            canvas.width as i32,
                            canvas.height as i32,
                        ) {
                            return Ok(Some(RegionSelect::Region(final_rect)));
                        }
                        // Tiny click without drag resets cleanly so user can try again.
                        drag.reset();
                        canvas.render_region_select_hint(mon);
                        dirty = full;
                    }
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    if e.state.contains(KeyButMask::CONTROL)
                        && matches!(ks, XK_C | XK_C_UPPER)
                        && !drag.dragging
                    {
                        return Ok(Some(RegionSelect::CopyFull));
                    }
                    match ks {
                        XK_ESCAPE => return Ok(None),
                        XK_RETURN | XK_KP_ENTER | XK_SPACE | XK_F | XK_F_UPPER
                            if !drag.dragging =>
                        {
                            return Ok(Some(RegionSelect::Region(
                                mon.clamp(canvas.width as i32, canvas.height as i32),
                            )));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if full_drag_transition || (drag.dragging && !dirty.is_empty()) {
            drag.composite_and_blit(overlay, canvas, full, full_drag_transition, dirty)?;
        } else if !dirty.is_empty() {
            overlay.blit(&canvas.out_bgra, canvas.width, canvas.height, dirty)?;
            overlay.flush()?;
        }
    }
}

/// Interactive region editor loop with arrow pointer annotation active by default.
fn run_editor_loop(
    overlay: &mut OverlayWindow<'_>,
    canvas: &mut OverlayCanvas,
    sel: Rect,
    mon: Rect,
) -> Result<EditorOutcome, String> {
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    let mut state = EditorState::new(canvas, sel, mon);

    overlay.set_cursor(overlay.crosshair_cursor);
    state.composite_and_blit(overlay, canvas, full)?;

    loop {
        let events = overlay.drain_events()?;
        let mut dirty = Rect::default();

        for ev in events {
            match ev {
                Event::Expose(e) if e.count == 0 => {
                    dirty = full;
                }
                Event::MotionNotify(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    if let Some((sx, sy)) = state.active_start {
                        let end = state.clamp_to_sel(px, py);
                        let cand =
                            Arrow::new((sx, sy), end, state.current_color(), state.thickness);
                        state.active_arrow = cand.is_valid().then_some(cand);
                        let cur_bounds = state
                            .active_arrow
                            .map_or(Rect::default(), |a| a.bounding_rect());
                        dirty = dirty
                            .union(state.prev_active_bounds)
                            .union(cur_bounds)
                            .expand(2);
                        state.prev_active_bounds = cur_bounds;
                        overlay.set_cursor(overlay.crosshair_cursor);
                    } else {
                        let next_hover = state.toolbar.hit_test(px, py);
                        if next_hover != state.hovered {
                            state.hovered = next_hover;
                            dirty = dirty.union(state.toolbar.bounds);
                        }
                        if next_hover.is_some() {
                            overlay.set_cursor(overlay.hand_cursor);
                        } else if sel.contains(px, py) {
                            overlay.set_cursor(overlay.crosshair_cursor);
                        } else {
                            overlay.set_cursor(overlay.ptr_cursor);
                        }
                    }
                }
                Event::ButtonPress(e) => {
                    let px = e.event_x as i32;
                    let py = e.event_y as i32;
                    match e.detail {
                        1 => {
                            if let Some(action) = state.toolbar.hit_test(px, py) {
                                match action {
                                    EditorAction::Color => dirty = dirty.union(state.cycle_color()),
                                    EditorAction::Undo => dirty = dirty.union(state.undo(canvas)),
                                    EditorAction::Reselect => return Ok(EditorOutcome::Reselect),
                                    EditorAction::Save => {
                                        return Ok(EditorOutcome::Save {
                                            region: sel,
                                            arrows: state.arrows,
                                        });
                                    }
                                    EditorAction::Copy => {
                                        return Ok(EditorOutcome::Copy {
                                            region: sel,
                                            arrows: state.arrows,
                                        });
                                    }
                                }
                            } else if sel.contains(px, py) {
                                state.active_start = Some((px, py));
                                state.active_arrow = None;
                                state.prev_active_bounds = Rect::default();
                                overlay.set_cursor(overlay.crosshair_cursor);
                            }
                        }
                        3 => {
                            if let Some(d) = state.cancel_active_drag() {
                                dirty = dirty.union(d);
                            } else {
                                return Ok(EditorOutcome::Cancelled);
                            }
                        }
                        4 => dirty = dirty.union(state.adjust_thickness(canvas, 1)),
                        5 => dirty = dirty.union(state.adjust_thickness(canvas, -1)),
                        _ => {}
                    }
                }
                Event::ButtonRelease(e) => {
                    if e.detail == 1 && state.active_start.is_some() {
                        dirty = dirty.union(state.commit_arrow(
                            e.event_x as i32,
                            e.event_y as i32,
                            canvas,
                        ));
                    }
                }
                Event::KeyPress(e) => {
                    let ks = overlay.keymap.keysym(e.detail);
                    let ctrl = e.state.contains(KeyButMask::CONTROL);
                    let shift = e.state.contains(KeyButMask::SHIFT);

                    if ks == XK_ESCAPE {
                        if let Some(d) = state.cancel_active_drag() {
                            dirty = dirty.union(d);
                            continue;
                        }
                        return Ok(EditorOutcome::Cancelled);
                    }

                    if state.active_start.is_some() {
                        continue;
                    }

                    match ks {
                        XK_RETURN | XK_KP_ENTER | XK_SPACE => {
                            return Ok(EditorOutcome::Copy {
                                region: sel,
                                arrows: state.arrows,
                            });
                        }
                        XK_C | XK_C_UPPER if ctrl => {
                            return Ok(EditorOutcome::Copy {
                                region: sel,
                                arrows: state.arrows,
                            });
                        }
                        XK_S | XK_S_UPPER => {
                            return Ok(EditorOutcome::Save {
                                region: sel,
                                arrows: state.arrows,
                            });
                        }
                        XK_R | XK_R_UPPER => return Ok(EditorOutcome::Reselect),
                        XK_Z | XK_Z_UPPER if shift => dirty = dirty.union(state.redo(canvas)),
                        XK_Y | XK_Y_UPPER if ctrl => dirty = dirty.union(state.redo(canvas)),
                        XK_Z | XK_Z_UPPER | XK_U | XK_U_UPPER | XK_BACKSPACE => {
                            dirty = dirty.union(state.undo(canvas));
                        }
                        XK_C | XK_C_UPPER => dirty = dirty.union(state.cycle_color()),
                        XK_1..=XK_5 => dirty = dirty.union(state.set_color((ks - XK_1) as usize)),
                        XK_KP_1..=XK_KP_5 => {
                            dirty = dirty.union(state.set_color((ks - XK_KP_1) as usize));
                        }
                        XK_PLUS | XK_EQUAL | XK_BRACKETRIGHT | XK_KP_ADD => {
                            dirty = dirty.union(state.adjust_thickness(canvas, 1));
                        }
                        XK_MINUS | XK_BRACKETLEFT | XK_KP_SUBTRACT => {
                            dirty = dirty.union(state.adjust_thickness(canvas, -1));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        if !dirty.is_empty() {
            state.composite_and_blit(overlay, canvas, dirty)?;
        }
    }
}
