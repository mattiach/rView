//! History: a sequence of immutable snapshots — undo/redo move between two stacks, no
//! inverse commands. A gesture (a drag, a slider held) replaces the current state without
//! touching `past` and becomes one entry at its end. Dirty = the current revision is not the one
//! of the last Save Project; Export/Overwrite only record `exported_revision`.

use super::apply::{Edit, EditError};
use super::model::{DocState, Geom, PointF, Redaction, Revision, Shape};
use super::picture::ImageData;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Entries kept (oldest dropped first).
pub const MAX_ENTRIES: usize = 500;
/// Estimated bytes kept (oldest dropped first).
pub const MAX_BYTES: usize = 256 << 20;

/// Session-wide revision counter: every new state gets a new number (>= 1).
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

fn new_revision() -> Revision {
    Revision(NEXT_REVISION.fetch_add(1, Ordering::Relaxed))
}

fn stamped(mut s: DocState) -> Arc<DocState> {
    s.revision = new_revision();
    Arc::new(s)
}

pub struct History {
    past: VecDeque<Arc<DocState>>,
    current: Arc<DocState>,
    future: Vec<Arc<DocState>>,
    /// State before the running gesture.
    gesture: Option<Arc<DocState>>,
    pub saved_revision: Option<Revision>,
    pub exported_revision: Option<Revision>,
    footprint: Footprint,
}

#[derive(Default)]
struct Footprint {
    objects: HashMap<usize, (usize, usize)>,
    images: HashMap<usize, (usize, usize)>,
    total: usize,
}

fn state_bytes(s: &DocState) -> usize {
    128 + (s.shapes.len() + s.redactions.len()) * size_of::<usize>()
}

fn shape_bytes(sh: &Shape) -> usize {
    size_of::<Shape>()
        + match &sh.geom {
            Geom::Pen { points } | Geom::Highlight { points } => points.len() * size_of::<PointF>(),
            Geom::Text { text, .. } => text.len(),
            _ => 0,
        }
}

fn shape_image(sh: &Shape) -> Option<&Arc<ImageData>> {
    match &sh.geom {
        Geom::Image { image, .. } => image.data.as_ref(),
        _ => None,
    }
}

impl Footprint {
    fn track(&mut self, s: &DocState, add: bool) {
        if add {
            self.total += state_bytes(s);
        } else {
            self.total -= state_bytes(s);
        }
        for sh in &s.shapes {
            let key = Arc::as_ptr(sh) as usize;
            if count(&mut self.objects, &mut self.total, key, shape_bytes(sh), add)
                && let Some(d) = shape_image(sh)
            {
                let key = Arc::as_ptr(d) as usize;
                count(&mut self.images, &mut self.total, key, d.bytes(), add);
            }
        }
        for r in &s.redactions {
            let key = Arc::as_ptr(r) as usize;
            count(&mut self.objects, &mut self.total, key, size_of::<Redaction>(), add);
        }
    }
}

fn count(map: &mut HashMap<usize, (usize, usize)>, total: &mut usize, key: usize, bytes: usize, add: bool) -> bool {
    if add {
        let e = map.entry(key).or_insert((0, bytes));
        e.0 += 1;
        if e.0 == 1 {
            *total += e.1;
        }
        return e.0 == 1;
    }
    let Some(e) = map.get_mut(&key) else { return false };
    e.0 -= 1;
    if e.0 > 0 {
        return false;
    }
    *total -= e.1;
    map.remove(&key);
    true
}

impl History {
    /// A new document (entering Markup from an image): clean.
    pub fn new(doc: DocState) -> History {
        let current = stamped(doc);
        let mut footprint = Footprint::default();
        footprint.track(&current, true);
        History {
            saved_revision: Some(current.revision),
            past: VecDeque::new(),
            current,
            future: Vec::new(),
            gesture: None,
            exported_revision: None,
            footprint,
        }
    }

    fn clear_future(&mut self) {
        for f in std::mem::take(&mut self.future) {
            self.footprint.track(&f, false);
        }
    }

    fn replace_current(&mut self, next: Arc<DocState>) -> Arc<DocState> {
        self.footprint.track(&next, true);
        std::mem::replace(&mut self.current, next)
    }

    /// A document read from a project (`revision` 0 after deserialisation): clean.
    pub fn from_loaded(doc: DocState) -> History {
        History::new(doc)
    }

    pub fn current(&self) -> &Arc<DocState> {
        &self.current
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_revision != Some(self.current.revision)
    }

    /// The image was exported in exactly the current state (prompt text).
    pub fn exported_current(&self) -> bool {
        self.exported_revision == Some(self.current.revision)
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = Some(self.current.revision);
    }

    pub fn mark_exported(&mut self) {
        self.exported_revision = Some(self.current.revision);
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty() || self.gesture.as_ref().is_some_and(|g| !Arc::ptr_eq(g, &self.current))
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn entries(&self) -> usize {
        self.past.len()
    }

    /// One edit = one entry.
    pub fn apply(&mut self, e: &Edit) -> Result<(), EditError> {
        self.end_gesture();
        let next = self.current.apply(e)?;
        self.push(stamped(next));
        Ok(())
    }

    fn push(&mut self, next: Arc<DocState>) {
        let prev = self.replace_current(next);
        self.past.push_back(prev);
        self.clear_future();
        self.trim();
    }

    pub fn in_gesture(&self) -> bool {
        self.gesture.is_some()
    }

    pub fn begin_gesture(&mut self) {
        self.end_gesture();
        self.gesture = Some(self.current.clone());
    }

    /// The gesture's edit is always relative to the state at its start (a drag sends the total
    /// offset so far). Outside a gesture it starts one.
    pub fn update_gesture(&mut self, e: &Edit) -> Result<(), EditError> {
        if self.gesture.is_none() {
            self.begin_gesture();
        }
        let base = self.gesture.clone().expect("gesture");
        let next = base.apply(e)?;
        let old = self.replace_current(stamped(next));
        self.footprint.track(&old, false);
        Ok(())
    }

    /// One history entry if the gesture changed something.
    pub fn end_gesture(&mut self) {
        let Some(base) = self.gesture.take() else { return };
        if !Arc::ptr_eq(&base, &self.current) {
            self.footprint.track(&base, true);
            self.past.push_back(base);
            self.clear_future();
            self.trim();
        }
    }

    /// Esc during a drag: back to the state before it, no entry.
    pub fn cancel_gesture(&mut self) {
        if let Some(base) = self.gesture.take() {
            let old = self.replace_current(base);
            self.footprint.track(&old, false);
        }
    }

    /// Undo closes a running gesture first.
    pub fn undo(&mut self) -> bool {
        self.end_gesture();
        let Some(prev) = self.past.pop_back() else { return false };
        self.future.push(std::mem::replace(&mut self.current, prev));
        true
    }

    pub fn redo(&mut self) -> bool {
        self.end_gesture();
        let Some(next) = self.future.pop() else { return false };
        self.past.push_back(std::mem::replace(&mut self.current, next));
        true
    }

    /// Rough size: per state its object lists, per object counted once (states share them).
    fn estimated_bytes(&self) -> usize {
        self.footprint.total
    }

    fn trim(&mut self) {
        while self.past.len() > MAX_ENTRIES || self.past.len() > 1 && self.estimated_bytes() > MAX_BYTES {
            if let Some(old) = self.past.pop_front() {
                self.footprint.track(&old, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::model::*;
    use std::collections::HashSet;

    impl History {
        fn full_estimate(&self) -> usize {
            let (mut seen, mut images, mut total) = (HashSet::new(), HashSet::new(), 0);
            for s in self.past.iter().chain([&self.current]).chain(self.future.iter()) {
                total += state_bytes(s);
                for sh in &s.shapes {
                    if seen.insert(Arc::as_ptr(sh) as usize) {
                        total += shape_bytes(sh);
                        if let Some(d) = shape_image(sh)
                            && images.insert(Arc::as_ptr(d) as usize)
                        {
                            total += d.bytes();
                        }
                    }
                }
                for r in &s.redactions {
                    if seen.insert(Arc::as_ptr(r) as usize) {
                        total += size_of::<Redaction>();
                    }
                }
            }
            total
        }
    }

    fn image(side: u32, seed: u32) -> Arc<ImageData> {
        let mut s = seed | 1;
        let img = image::RgbaImage::from_fn(side, side, |_, _| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            image::Rgba([s as u8, (s >> 8) as u8, (s >> 16) as u8, 255])
        });
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        ImageData::from_file(&png, None, &Default::default()).unwrap()
    }

    fn rect(x: f32) -> RectF {
        RectF {
            x,
            y: 10.0,
            w: 40.0,
            h: 30.0,
        }
    }

    fn shape(h: &History, kind: u32, images: &[Arc<ImageData>]) -> Shape {
        let geom = match kind % 3 {
            0 => Geom::Pen {
                points: (0..20)
                    .map(|i| PointF {
                        x: i as f32,
                        y: (kind % 50) as f32,
                    })
                    .collect(),
            },
            1 => Geom::Text {
                rect: rect(5.0),
                rotation: 0.0,
                text: "x".repeat(1 + kind as usize % 300),
                font: FontSpec {
                    family: crate::edit::text::DEFAULT_FAMILY.into(),
                    size: 20.0,
                    weight: 400,
                    italic: false,
                },
                align: TextAlign::default(),
            },
            _ => {
                let d = images[kind as usize % images.len()].clone();
                Geom::Image {
                    rect: rect(20.0),
                    rotation: 0.0,
                    image: crate::edit::picture::ImageRef {
                        id: d.id.clone(),
                        data: Some(d),
                    },
                }
            }
        };
        let style = Style::default_for(geom.kind());
        Shape {
            id: h.current().peek_id(),
            geom,
            style,
        }
    }

    #[test]
    fn incremental_footprint_matches_a_full_scan() {
        let images: Vec<Arc<ImageData>> = (0..3).map(|i| image(8 + i, i + 1)).collect();
        let mut h = History::new(DocState::new(400, 300));
        let mut s = 0x2545_F491u32;
        let mut most = 0;
        for step in 0..3000 {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let ids: Vec<ObjectId> = h.current().shapes.iter().map(|x| x.id).collect();
            let pick = ids.get(s as usize % ids.len().max(1)).copied();
            match s % 10 {
                0 | 1 => {
                    let sh = shape(&h, s >> 8, &images);
                    let _ = h.apply(&Edit::AddShape(sh));
                }
                2 => {
                    let r = Redaction {
                        id: h.current().peek_id(),
                        area: Area::Rect {
                            rect: rect(50.0),
                            rotation: 0.0,
                        },
                        kind: RedactKind::Blur { radius: 4.0 },
                    };
                    let _ = h.apply(&Edit::AddRedaction(r));
                }
                3 => {
                    if let Some(id) = pick {
                        let _ = h.apply(&Edit::Remove(vec![id]));
                    }
                }
                4 | 5 => {
                    if let Some(id) = pick {
                        let i = h.current().shapes.iter().position(|x| x.id == id).unwrap();
                        let style = Style {
                            width: 1.0 + (s >> 4) as f32 % 5.0,
                            ..h.current().shapes[i].style.clone()
                        };
                        let _ = h.update_gesture(&Edit::UpdateShape {
                            id,
                            geom: None,
                            style: Some(style),
                        });
                    }
                }
                6 => h.end_gesture(),
                7 => h.cancel_gesture(),
                8 => {
                    h.undo();
                }
                _ => {
                    h.redo();
                }
            }
            most = most.max(h.entries());
            if step % 7 == 0 {
                assert_eq!(h.estimated_bytes(), h.full_estimate(), "step {step}");
            }
        }
        assert_eq!(h.estimated_bytes(), h.full_estimate());
        assert_eq!(most, MAX_ENTRIES, "the entry limit was reached, never passed");
    }

    #[test]
    fn watermark_pixels_count_toward_the_limit() {
        let mut h = History::new(DocState::new(4000, 3000));
        for i in 0..40 {
            let d = image(1024, i * 7919 + 1);
            let sh = shape(&h, 2, &[d]);
            let id = sh.id;
            h.apply(&Edit::AddShape(sh)).unwrap();
            h.apply(&Edit::Remove(vec![id])).unwrap();
            assert!(h.estimated_bytes() <= MAX_BYTES, "{} bytes", h.estimated_bytes());
        }
        assert!(h.entries() < 80, "old entries dropped: {}", h.entries());
        assert!(h.can_undo());
        assert_eq!(h.estimated_bytes(), h.full_estimate());
    }
}
