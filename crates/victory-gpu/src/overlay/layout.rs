//! The F3 HUD's per-element layout: where each part of the HUD sits and how
//! large it is drawn, on top of the global HUD scale (`VICTORY_OVERLAY_SCALE`,
//! [`super::pixels_per_point`]). Edited from the F1 menu's Overlay tab and kept
//! in `overlay.txt` (`hud_layout=...`).
//!
//! Every element starts at the identity: its built-in slot and its built-in
//! size. An untouched layout therefore draws exactly the HUD it always did (the
//! drawing path takes no extra step for an identity element). An edited element
//! is moved by an x/y offset and scaled around its own top-left; the rest of
//! the HUD keeps its slots, so one element can be nudged without re-flowing the
//! others.
//!
//! Offsets are in points at the HUD's design size (1 at 1080 lines), before the
//! global HUD scale. The overlay paints points at `pixels_per_point`, which
//! carries that global scale, so the per-element offset and the per-element
//! scale are both multiplied by it exactly once: the two compose, the
//! per-element value is on top of the global one, never instead of it.
//!
//! The saved value is `element=x,y,scale` entries separated by `;`. Elements
//! this build does not know, and entries that do not parse, are ignored: an old
//! or hand-edited file can never take the HUD away.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use egui::Vec2;
use egui::emath::TSTransform;
use egui::{Pos2, vec2};

/// The key in `overlay.txt` that holds the editor's values.
const SETTINGS_KEY: &str = "hud_layout";

/// One part of the F3 HUD the layout editor can move and scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HudElement {
    /// The primary readout: FPS, frame time and the 1% low (with the optional
    /// graph on its own element below it).
    Fps,
    /// The live frame-time sparkline (`VICTORY_HUD_GRAPH`).
    Graph,
    /// The GPU busy percentage and time.
    Gpu,
    /// Video memory used of the budget.
    Vram,
    /// Processor load and system RAM (`VICTORY_HUD_CPU_RAM`).
    CpuRam,
    /// Translator developer metrics: submit time, late lists
    /// (`VICTORY_HUD_DEV`).
    Dev,
    /// Pipelines still compiling (shown only while they compile).
    Pso,
    /// The build, console, card and CPU footer.
    Identity,
}

impl HudElement {
    /// Every element, in the order the editor lists them.
    pub(crate) const ALL: [Self; 8] =
        [Self::Fps, Self::Graph, Self::Gpu, Self::Vram, Self::CpuRam, Self::Dev, Self::Pso, Self::Identity];

    /// Index into [`HudLayout`]'s array.
    fn index(self) -> usize {
        self as usize
    }

    /// Stable key in `overlay.txt` and in the menu's row ids.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Fps => "fps",
            Self::Graph => "graph",
            Self::Gpu => "gpu",
            Self::Vram => "vram",
            Self::CpuRam => "cpu_ram",
            Self::Dev => "dev",
            Self::Pso => "pso",
            Self::Identity => "identity",
        }
    }

    /// The element's name in the F1 editor.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fps => "FPS & frame time",
            Self::Graph => "Frame-time graph",
            Self::Gpu => "GPU",
            Self::Vram => "VRAM",
            Self::CpuRam => "CPU & RAM",
            Self::Dev => "Developer metrics",
            Self::Pso => "Pipeline count",
            Self::Identity => "Version footer",
        }
    }

    /// The element named by `key`, if this build has it.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|element| element.key() == key)
    }
}

/// How one element is laid out: moved from its slot and scaled around its
/// top-left, before the global HUD scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HudElementLayout {
    /// Moved right and down by this many points.
    pub(crate) offset: Vec2,
    /// Size multiplier on top of the global HUD scale (1: the built-in size).
    pub(crate) scale: f32,
}

impl HudElementLayout {
    /// The built-in slot and size: no change at all.
    pub(crate) const IDENTITY: Self = Self { offset: Vec2::ZERO, scale: 1.0 };

    /// The furthest an element may be moved, in points (at 1080 lines).
    pub(crate) const MAX_OFFSET: f32 = 240.0;
    /// The smallest an element's own scale may be.
    pub(crate) const MIN_SCALE: f32 = 0.5;
    /// The largest an element's own scale may be.
    pub(crate) const MAX_SCALE: f32 = 2.0;

    /// The same layout with values that are not finite (or out of range) put
    /// back in range, so a hand-edited file cannot fling an element offscreen.
    pub(crate) fn clamped(self) -> Self {
        let offset = |value: f32| {
            if value.is_finite() {
                value.clamp(-Self::MAX_OFFSET, Self::MAX_OFFSET)
            } else {
                0.0
            }
        };
        let scale = if self.scale.is_finite() {
            self.scale.clamp(Self::MIN_SCALE, Self::MAX_SCALE)
        } else {
            1.0
        };
        Self { offset: vec2(offset(self.offset.x), offset(self.offset.y)), scale }
    }

    /// Whether this element is exactly at its built-in slot and size (the
    /// drawing path then takes no extra step).
    pub(crate) fn is_identity(self) -> bool {
        self.offset == Vec2::ZERO && self.scale == 1.0
    }

    /// The transform the HUD layer applies to the element's drawing: its
    /// `pivot` (the element's top-left in points) moves by [`Self::offset`]
    /// and everything around it scales by [`Self::scale`].
    ///
    /// The global HUD scale is not part of this transform: the layer paints
    /// points at `pixels_per_point`, which carries it, so both the offset and
    /// the scale below are multiplied by it once on the way to pixels.
    pub(crate) fn layer_transform(self, pivot: Pos2) -> TSTransform {
        let value = self.clamped();
        if value.is_identity() {
            return TSTransform::IDENTITY;
        }
        // `scale * p + (1 - scale) * pivot + offset` keeps `pivot` at
        // `pivot + offset` while scaling around it.
        TSTransform::new(value.offset + (1.0 - value.scale) * pivot.to_vec2(), value.scale)
    }

    /// `"x,y,scale"` in `overlay.txt`.
    fn encode(self) -> String {
        format!("{:.1},{:.1},{:.3}", self.offset.x, self.offset.y, self.scale)
    }

    /// [`Self::encode`] read back; `None` for anything that is not three
    /// numbers.
    fn decode(spec: &str) -> Option<Self> {
        let mut parts = spec.split(',');
        let mut number = || -> Option<f32> { parts.next()?.trim().parse::<f32>().ok() };
        let offset = vec2(number()?, number()?);
        let scale = number()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { offset, scale }.clamped())
    }
}

impl Default for HudElementLayout {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Every F3 HUD element's layout, in [`HudElement::ALL`] order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HudLayout {
    elements: [HudElementLayout; HudElement::ALL.len()],
}

impl HudLayout {
    /// The built-in HUD: every element at its slot and size.
    pub(crate) fn new() -> Self {
        Self { elements: [HudElementLayout::IDENTITY; HudElement::ALL.len()] }
    }

    /// How `element` is laid out now.
    pub(crate) fn get(&self, element: HudElement) -> HudElementLayout {
        self.elements[element.index()]
    }

    /// Sets how `element` is laid out (values are put back in range).
    pub(crate) fn set(&mut self, element: HudElement, value: HudElementLayout) {
        self.elements[element.index()] = value.clamped();
    }

    /// Whether every element is exactly at its built-in slot and size.
    pub(crate) fn is_identity(&self) -> bool {
        self.elements.iter().all(|element| element.is_identity())
    }

    /// Puts every element back to its built-in slot and size.
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    /// Puts one element back to its built-in slot and size.
    pub(crate) fn reset_element(&mut self, element: HudElement) {
        self.set(element, HudElementLayout::IDENTITY);
    }

    /// `element=x,y,scale;...` for `overlay.txt`; identity elements are left
    /// out, so an untouched HUD saves as an empty value.
    pub(crate) fn encode(&self) -> String {
        HudElement::ALL
            .into_iter()
            .filter(|element| !self.get(*element).is_identity())
            .map(|element| format!("{}={}", element.key(), self.get(element).encode()))
            .collect::<Vec<_>>()
            .join(";")
    }

    /// [`Self::encode`] read back. Unknown elements and unparseable entries are
    /// ignored; what is left is put back in range.
    pub(crate) fn decode(spec: &str) -> Self {
        let mut layout = Self::new();
        for entry in spec.split(';') {
            let Some((key, value)) = entry.split_once('=') else { continue };
            let Some(element) = HudElement::from_key(key.trim()) else { continue };
            if let Some(value) = HudElementLayout::decode(value) {
                layout.set(element, value);
            }
        }
        layout
    }
}

impl Default for HudLayout {
    fn default() -> Self {
        Self::new()
    }
}

/// The layout the run started with: `overlay.txt` read once, for the F1
/// "Reset page" ("how the run started").
fn start() -> &'static HudLayout {
    static START: OnceLock<HudLayout> = OnceLock::new();
    START.get_or_init(|| HudLayout::decode(super::saved(SETTINGS_KEY).as_deref().unwrap_or_default()))
}

/// The layout while it is being edited: every drag frame changes it in memory,
/// and `overlay.txt` is written once when the gesture finishes (one write per
/// drag, not one per changed value).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayoutEdit {
    layout: HudLayout,
    /// Values changed since the last write.
    pending: bool,
}

impl LayoutEdit {
    /// An edit of `layout` with nothing pending: the saved value is up to date.
    pub(crate) fn new(layout: HudLayout) -> Self {
        Self { layout, pending: false }
    }

    /// The layout as edited so far.
    pub(crate) fn layout(&self) -> &HudLayout {
        &self.layout
    }

    /// Whether there are values `overlay.txt` does not have yet.
    #[cfg(test)]
    pub(crate) fn is_pending(&self) -> bool {
        self.pending
    }

    /// Applies one drag frame in memory; nothing is written.
    pub(crate) fn set(&mut self, element: HudElement, value: HudElementLayout) {
        let before = self.layout.clone();
        self.layout.set(element, value);
        self.pending |= self.layout != before;
    }

    /// Puts one element back to its built-in slot and size in memory.
    pub(crate) fn reset_element(&mut self, element: HudElement) {
        let before = self.layout.clone();
        self.layout.reset_element(element);
        self.pending |= self.layout != before;
    }

    /// Puts every element back to its built-in slot and size in memory.
    pub(crate) fn reset(&mut self) {
        let before = self.layout.clone();
        self.layout.reset();
        self.pending |= self.layout != before;
    }

    /// Takes on `layout` (the run's start) in memory.
    pub(crate) fn restore(&mut self, layout: &HudLayout) {
        self.pending |= self.layout != *layout;
        self.layout = layout.clone();
    }

    /// Writes the layout once if anything changed since the last write, then
    /// forgets the pending state; returns whether it wrote.
    pub(crate) fn finish(&mut self, write: impl FnOnce(&HudLayout)) -> bool {
        if !self.pending {
            return false;
        }
        self.pending = false;
        write(&self.layout);
        true
    }
}

/// Whether the layout editor is in the middle of a drag or a text edit: while it
/// is, changed values stay in memory and nothing is written.
static EDITING: AtomicBool = AtomicBool::new(false);

/// The layout being edited now, seeded from [`start`], so the saved value is the
/// run's own starting point.
fn edit() -> &'static Mutex<LayoutEdit> {
    static EDIT: OnceLock<Mutex<LayoutEdit>> = OnceLock::new();
    EDIT.get_or_init(|| Mutex::new(LayoutEdit::new(start().clone())))
}

/// [`edit`], with a poisoned lock taken as it is: a HUD layout cannot tear.
fn locked() -> MutexGuard<'static, LayoutEdit> {
    edit().lock().unwrap_or_else(|e| e.into_inner())
}

/// The F3 HUD's element layout now (a copy, taken once a frame by the HUD).
pub(crate) fn hud_layout() -> HudLayout {
    locked().layout().clone()
}

/// The element layout the run started with, for the F1 "Reset page".
pub(crate) fn start_layout() -> HudLayout {
    start().clone()
}

/// Starts a menu frame: no layout gesture is active until the editor notes one.
pub(crate) fn begin_menu_frame() {
    EDITING.store(false, Ordering::Relaxed);
}

/// Notes that the layout editor is (or is no longer) in the middle of a drag or
/// a text edit.
pub(crate) fn set_editing(editing: bool) {
    EDITING.store(editing, Ordering::Relaxed);
}

/// Applies one live layout change in memory. `overlay.txt` is only written by
/// [`finish_edit`] when the gesture ends, so a single drag does not rewrite the
/// whole settings file on the UI path.
pub(crate) fn set_element(element: HudElement, value: HudElementLayout) {
    locked().set(element, value);
}

/// Writes the layout once if any changed value is still pending.
pub(crate) fn finish_edit() {
    locked().finish(save);
}

/// [`finish_edit`], but only when no drag or text edit is in progress: called at
/// the end of a menu frame, so an edit cut short by closing the menu is kept.
pub(crate) fn finish_edit_if_idle() {
    if !EDITING.load(Ordering::Relaxed) {
        finish_edit();
    }
}

/// Puts every element back to its built-in slot and size, and keeps that (one
/// write, immediately: a reset is not a drag).
pub(crate) fn reset() {
    let mut draft = locked();
    draft.reset();
    draft.finish(save);
}

/// Puts one element back to its built-in slot and size, and keeps that.
pub(crate) fn reset_element(element: HudElement) {
    let mut draft = locked();
    draft.reset_element(element);
    draft.finish(save);
}

/// Puts the whole layout back to how the run started, and keeps that.
pub(crate) fn restore_start() {
    let mut draft = locked();
    draft.restore(start());
    draft.finish(save);
}

/// Writes `layout` to `overlay.txt` as the `hud_layout` setting.
fn save(layout: &HudLayout) {
    super::save(SETTINGS_KEY, &layout.encode());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() <= 1e-4, "{actual} != {expected}");
    }

    #[test]
    fn every_element_starts_at_its_built_in_slot_and_size() {
        let layout = HudLayout::new();
        assert!(layout.is_identity());
        for element in HudElement::ALL {
            assert_eq!(layout.get(element), HudElementLayout::IDENTITY, "{} is not the identity", element.key());
        }
        assert!(layout.encode().is_empty(), "an untouched HUD saves as an empty value");
        assert_eq!(HudLayout::decode(""), layout);
    }

    #[test]
    fn per_element_offsets_and_scale_round_trip_through_the_settings() {
        let mut layout = HudLayout::new();
        layout.set(HudElement::Fps, HudElementLayout { offset: vec2(12.0, -6.0), scale: 1.25 });
        layout.set(HudElement::Gpu, HudElementLayout { offset: vec2(-3.5, 4.0), scale: 0.75 });
        let saved = layout.encode();
        assert!(saved.contains("fps=12.0,-6.0,1.250"), "{saved}");
        assert!(saved.contains("gpu=-3.5,4.0,0.750"), "{saved}");
        assert!(!saved.contains("vram="), "identity elements are not saved: {saved}");
        assert_eq!(HudLayout::decode(&saved), layout);
        // Untouched elements stay built-in.
        assert!(layout.get(HudElement::Vram).is_identity());
    }

    #[test]
    fn an_unknown_or_unparseable_entry_is_ignored() {
        assert_eq!(HudElement::from_key("frametime"), None);
        let layout = HudLayout::decode("fps=10.0,-6.0,1.250;frametime=5,5,5;gpu=nope;vram=1,2;cpu_ram=,,;dev=0,0,1.0;;");
        assert_eq!(layout.get(HudElement::Fps), HudElementLayout { offset: vec2(10.0, -6.0), scale: 1.25 });
        // A value that is exactly the identity is set but is still no change.
        assert!(layout.get(HudElement::Dev).is_identity());
        // Everything the build does not know (or cannot read) stays built-in.
        for element in [HudElement::Graph, HudElement::Gpu, HudElement::Vram, HudElement::CpuRam, HudElement::Pso, HudElement::Identity] {
            assert!(layout.get(element).is_identity(), "{}", element.key());
        }
        // Hand-edited values are put back in range instead of flinging the HUD.
        let extreme = HudLayout::decode("fps=9999,-9999,9;graph=NaN,0,NaN");
        assert_eq!(extreme.get(HudElement::Fps).offset, vec2(HudElementLayout::MAX_OFFSET, -HudElementLayout::MAX_OFFSET));
        close(extreme.get(HudElement::Fps).scale, HudElementLayout::MAX_SCALE);
        assert!(extreme.get(HudElement::Graph).is_identity());
    }

    #[test]
    fn reset_puts_every_element_back_and_one_reset_only_touches_that_element() {
        let mut layout = HudLayout::new();
        layout.set(HudElement::Fps, HudElementLayout { offset: vec2(1.0, 2.0), scale: 1.5 });
        layout.set(HudElement::Gpu, HudElementLayout { offset: vec2(3.0, 4.0), scale: 0.5 });
        assert!(!layout.is_identity());

        layout.reset_element(HudElement::Fps);
        assert!(layout.get(HudElement::Fps).is_identity());
        assert_eq!(layout.get(HudElement::Gpu), HudElementLayout { offset: vec2(3.0, 4.0), scale: 0.5 });

        layout.reset();
        assert!(layout.is_identity());
        assert!(layout.encode().is_empty());
    }

    #[test]
    fn the_element_transform_moves_and_scales_around_the_top_left() {
        let value = HudElementLayout { offset: vec2(12.0, -6.0), scale: 1.25 };
        let pivot = Pos2::new(100.0, 200.0);
        let transform = value.layer_transform(pivot);
        // The element's top-left moves by exactly the stored offset.
        assert_eq!(transform.mul_pos(pivot), Pos2::new(112.0, 194.0));
        // Content is scaled around it: 40 points to the right becomes 50.
        let inside = transform.mul_pos(Pos2::new(140.0, 250.0));
        close(inside.x, 112.0 + 1.25 * 40.0);
        close(inside.y, 194.0 + 1.25 * 50.0);
        // The identity leaves the drawing exactly where it was.
        assert_eq!(HudElementLayout::IDENTITY.layer_transform(pivot), TSTransform::IDENTITY);
    }

    #[test]
    fn the_element_transform_composes_with_the_global_hud_scale() {
        let mut layout = HudLayout::new();
        layout.set(HudElement::Fps, HudElementLayout { offset: vec2(12.0, -6.0), scale: 1.25 });
        let pivot = Pos2::new(100.0, 200.0);
        let transform = layout.get(HudElement::Fps).layer_transform(pivot);
        // The layer paints points at `pixels_per_point`, which already carries
        // the global HUD scale (`VICTORY_OVERLAY_SCALE`, as #354's global HUD
        // scale does for the title's own HUD): at 1080 lines it is exactly the
        // global factor.
        for global in [0.75_f32, 1.0, 1.5] {
            let pixels_per_point = crate::overlay::pixels_per_point(1080, global);
            close(pixels_per_point, global);
            // The moved top-left: the element's own offset, then the global scale.
            let slot = pivot * pixels_per_point;
            let moved = transform.mul_pos(pivot) * pixels_per_point;
            close(moved.x - slot.x, 12.0 * global);
            close(moved.y - slot.y, -6.0 * global);
            // The drawn size: the per-element scale is on top of the global one,
            // never instead of it.
            close(transform.scaling * pixels_per_point, 1.25 * global);
            assert!((transform.scaling * pixels_per_point - global).abs() > 1e-3, "the per-element scale was dropped");
        }
    }

    #[test]
    fn a_drag_sequence_writes_the_settings_once_when_it_finishes() {
        let mut edit = LayoutEdit::new(HudLayout::new());
        let mut writes: Vec<String> = Vec::new();
        // Every frame of the drag changes the value in memory; nothing is
        // written while the gesture lasts.
        for x in [3.0_f32, 7.5, 12.0] {
            edit.set(HudElement::Fps, HudElementLayout { offset: vec2(x, -6.0), scale: 1.0 });
            assert!(edit.is_pending());
            assert!(writes.is_empty(), "a drag frame wrote overlay.txt");
        }
        // Releasing the drag writes the whole sequence once.
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 1, "one drag must write the settings once");
        assert!(writes[0].contains("fps=12.0,-6.0,1.000"), "{}", writes[0]);
        // The idle menu frames after the gesture write nothing.
        assert!(!edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 1);
        // A second drag is one more write, with its own final value.
        edit.set(HudElement::Fps, HudElementLayout { offset: vec2(-4.0, 2.0), scale: 1.0 });
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 2);
        assert!(writes[1].contains("fps=-4.0,2.0,1.000"), "{}", writes[1]);
    }

    #[test]
    fn a_reset_writes_the_built_in_layout_once() {
        let mut edit = LayoutEdit::new(HudLayout::new());
        edit.set(HudElement::Fps, HudElementLayout { offset: vec2(5.0, 6.0), scale: 1.25 });
        edit.set(HudElement::Gpu, HudElementLayout { offset: vec2(7.0, 8.0), scale: 0.75 });
        let mut writes: Vec<String> = Vec::new();
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 1);
        // "Reset every element" writes immediately: it is not a drag.
        edit.reset();
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 2, "the reset must be kept");
        assert_eq!(writes[1], "", "the built-in layout saves as an empty value");
        assert!(edit.layout().is_identity());
        // Resetting an already built-in layout writes nothing.
        edit.reset();
        assert!(!edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 2);
    }

    #[test]
    fn resetting_one_element_and_restoring_the_run_start_write_once() {
        let start = HudLayout::decode("fps=5.0,6.0,1.000;gpu=7.0,8.0,1.000");
        let mut edit = LayoutEdit::new(start.clone());
        edit.set(HudElement::Vram, HudElementLayout { offset: vec2(1.0, 2.0), scale: 1.0 });
        edit.set(HudElement::Fps, HudElementLayout { offset: vec2(9.0, 9.0), scale: 1.0 });
        let mut writes: Vec<String> = Vec::new();
        // "Reset this element" writes immediately, and only that element changes.
        edit.reset_element(HudElement::Fps);
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 1);
        assert!(!writes[0].contains("fps="), "{}", writes[0]);
        assert!(writes[0].contains("gpu=7.0,8.0,1.000"), "{}", writes[0]);
        assert!(writes[0].contains("vram=1.0,2.0,1.000"), "{}", writes[0]);
        // "Reset page" puts the whole run start back in one write.
        edit.restore(&start);
        assert!(edit.finish(|layout| writes.push(layout.encode())));
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[1], start.encode());
        assert_eq!(edit.layout(), &start);
    }
}
