//! Dirty rectangles for Windows software and virtual adapters. Retain typed
//! primitives, never pixels or atlas textures. Compare the fields used by the
//! shaders (including order), without hashing or reading padding bytes.
use super::*;
use gpui::{Bounds, ScaledPixels, TransformationMatrix};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Damage {
    Full,
    Region(RECT),
    Unchanged,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct PathLayer {
    shadows: usize,
    quads: usize,
    underlines: usize,
    monochrome_sprites: usize,
    subpixel_sprites: usize,
    polychrome_sprites: usize,
    paths: usize,
}

/// Keep exactly the data consumed by the path shaders. GPUI keeps path
/// order private, so also record how many items of each kind precede
/// each path batch. A path can move in front of text without moving in XY.
#[derive(Default)]
pub(super) struct PathData {
    pub(super) paints: Vec<PathPaint>,
    pub(super) curves: Vec<PathCurve>,
    pub(super) tiles: Vec<PathTile>,
    layers: Vec<PathLayer>,
}

impl PathData {
    pub(super) fn new(scene: &Scene) -> Self {
        let mut data = Self::default();
        for path in &scene.paths {
            path.append_to(&mut data.paints, &mut data.curves, &mut data.tiles);
        }
        data
    }

    fn capture_layers(&mut self, scene: &Scene) {
        if scene.paths.is_empty() {
            return;
        }
        let mut cursor = PathLayer::default();
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Shadows(range) => cursor.shadows = range.end,
                PrimitiveBatch::Quads(range) => cursor.quads = range.end,
                PrimitiveBatch::Underlines(range) => cursor.underlines = range.end,
                PrimitiveBatch::MonochromeSprites { range, .. } => {
                    cursor.monochrome_sprites = range.end
                }
                PrimitiveBatch::SubpixelSprites { range, .. } => {
                    cursor.subpixel_sprites = range.end
                }
                PrimitiveBatch::PolychromeSprites { range, .. } => {
                    cursor.polychrome_sprites = range.end
                }
                PrimitiveBatch::Paths(range) => {
                    cursor.paths = range.end;
                    self.layers.push(cursor);
                    if range.end == scene.paths.len() {
                        break;
                    }
                }
                PrimitiveBatch::Surfaces(_) | PrimitiveBatch::NativeViews(_) => {}
            }
        }
    }

    fn same_as(&self, other: &Self) -> bool {
        self.layers
            .iter()
            .map(|l| l.paths)
            .eq(other.layers.iter().map(|l| l.paths))
            && self.tiles == other.tiles
            && self.curves == other.curves
            && self.paints.len() == other.paints.len()
            && self.paints.iter().zip(&other.paints).all(|(a, b)| {
                a.bounds == b.bounds
                    && a.color == b.color
                    && a.content_mask == b.content_mask
                    && a.even_odd == b.even_odd
            })
    }
}

#[derive(Default)]
pub(super) struct History {
    pub(super) paths: PathData,
    background: WindowBackgroundAppearance,
    quads: Vec<Quad>,
    shadows: Vec<Shadow>,
    underlines: Vec<Underline>,
    monochrome_sprites: Vec<MonochromeSprite>,
    subpixel_sprites: Vec<SubpixelSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
}

impl History {
    pub(super) fn update(
        previous: &mut Option<Box<Self>>,
        scene: &Scene,
        background: WindowBackgroundAppearance,
        width: u32,
        height: u32,
    ) -> Damage {
        // External surfaces can change independently of GPUI.
        // Bound the snapshot even when a window contains many terminal cells.
        let mut paths = PathData::new(scene);
        paths.capture_layers(scene);
        let bytes = size_of_val(&paths.paints[..])
            + size_of_val(&paths.curves[..])
            + size_of_val(&paths.tiles[..])
            + size_of_val(&paths.layers[..])
            + size_of_val(&scene.quads[..])
            + size_of_val(&scene.shadows[..])
            + size_of_val(&scene.underlines[..])
            + size_of_val(&scene.monochrome_sprites[..])
            + size_of_val(&scene.subpixel_sprites[..])
            + size_of_val(&scene.polychrome_sprites[..]);
        if bytes > 1024 * 1024 || !scene.surfaces.is_empty() {
            log::trace!(
                "D3D11 non-retained: {bytes} bytes, {} paths, {} surfaces",
                scene.paths.len(),
                scene.surfaces.len()
            );
            *previous = None;
            return Damage::Full;
        }

        let full = previous.as_ref().is_none_or(|h| h.background != background);
        let history = previous.get_or_insert_with(Box::default);
        history.background = background;
        let mut damage = if full {
            Damage::Full
        } else {
            Damage::Unchanged
        };
        let paths_changed = !full && !history.paths.same_as(&paths);
        if paths_changed {
            for tile in history.paths.tiles.iter().chain(&paths.tiles) {
                damage.include_edges(
                    tile.top_left.x,
                    tile.top_left.y,
                    tile.bottom_right.x,
                    tile.bottom_right.y,
                );
            }
        }
        // An insertion before an unchanged path (e.g. a blinking caret)
        // shifts every subsequent batch index without moving the path.
        // Trim common suffixes *within* each corresponding layer. An item
        // crossing a path is then removed and inserted, dirtying its bounds
        // on both sides. If path geometry changed, all its tiles are dirty.
        macro_rules! compare {
            ($list:ident, $bounds:expr, $($field:ident),+) => {{
                let old = &mut history.$list;
                let new = &scene.$list;
                if damage != Damage::Full {
                    let (mut a, mut b) = (0, 0);
                    let mut diff = |end_a: usize, end_b: usize| {
                        damage.diff(&old[a..end_a], &new[b..end_b], $bounds, |a, b| {
                            a.order == b.order && a.bounds == b.bounds && a.content_mask == b.content_mask
                                $(&& a.$field == b.$field)+
                        });
                        (a, b) = (end_a, end_b);
                    };
                    if !paths_changed {
                        for (before, after) in history.paths.layers.iter().zip(&paths.layers) {
                            diff(before.$list, after.$list);
                        }
                    }
                    diff(old.len(), new.len());
                }
                if damage != Damage::Unchanged {
                    old.clone_from(new);
                }
            }};
        }
        compare!(
            quads,
            |q| q.bounds,
            border_style,
            background,
            border_color,
            corner_radii,
            border_widths
        );
        compare!(
            shadows,
            |s| s.bounds,
            blur_radius,
            corner_radii,
            color,
            shape_bounds,
            shape_corner_radii,
            inset
        );
        compare!(underlines, |u| u.bounds, color, thickness, wavy);
        compare!(
            polychrome_sprites,
            |s| s.bounds,
            tile,
            grayscale,
            opacity,
            corner_radii
        );
        // The shader clips a transformed glyph to its mask in screen space.
        compare!(
            monochrome_sprites,
            |s| {
                if s.transformation == TransformationMatrix::unit() {
                    s.bounds
                } else {
                    s.content_mask.bounds
                }
            },
            tile,
            color,
            transformation,
            animation
        );
        compare!(
            subpixel_sprites,
            |s| {
                if s.transformation == TransformationMatrix::unit() {
                    s.bounds
                } else {
                    s.content_mask.bounds
                }
            },
            tile,
            color,
            transformation
        );

        history.paths = paths;
        if let Damage::Region(mut r) = damage {
            r.left = r.left.max(0);
            r.top = r.top.max(0);
            r.right = r.right.min(width as i32);
            r.bottom = r.bottom.min(height as i32);
            if r.left >= r.right || r.top >= r.bottom {
                return Damage::Unchanged;
            }
            let pixels = (r.right - r.left) as u64 * (r.bottom - r.top) as u64;
            if pixels * 4 >= width as u64 * height as u64 * 3 {
                log::trace!("D3D11 large region {r:?}");
                return Damage::Full;
            }
            return Damage::Region(r);
        }
        damage
    }
}

impl Damage {
    fn diff<T>(
        &mut self,
        old: &[T],
        new: &[T],
        bounds: impl Fn(&T) -> Bounds<ScaledPixels>,
        same: impl Fn(&T, &T) -> bool,
    ) {
        // A single insertion should not dirty every following row.
        let suffix = if old.len() == new.len() {
            0
        } else {
            old.iter()
                .rev()
                .zip(new.iter().rev())
                .take_while(|(a, b)| same(a, b))
                .count()
        };
        let old = &old[..old.len() - suffix];
        let new = &new[..new.len() - suffix];
        let shared = old.len().min(new.len());
        for (a, b) in old.iter().zip(new) {
            if !same(a, b) {
                self.include(bounds(a));
                self.include(bounds(b));
            }
        }
        for item in old[shared..].iter().chain(&new[shared..]) {
            self.include(bounds(item));
        }
    }

    fn include(&mut self, bounds: Bounds<ScaledPixels>) {
        let (x, y) = (bounds.origin.x.0, bounds.origin.y.0);
        let (x2, y2) = (bounds.right().0, bounds.bottom().0);
        self.include_edges(x, y, x2, y2);
    }

    fn include_edges(&mut self, x: f32, y: f32, x2: f32, y2: f32) {
        if ![x, y, x2, y2].into_iter().all(f32::is_finite) || x2 < x || y2 < y {
            *self = Self::Full;
            return;
        }
        // Include a pixel on each side for rasterization at fractional DPI.
        let b = RECT {
            left: (x.floor() as i32).saturating_sub(1),
            top: (y.floor() as i32).saturating_sub(1),
            right: (x2.ceil() as i32).saturating_add(1),
            bottom: (y2.ceil() as i32).saturating_add(1),
        };
        match self {
            Self::Full => {}
            Self::Unchanged => *self = Self::Region(b),
            Self::Region(r) => {
                r.left = r.left.min(b.left);
                r.top = r.top.min(b.top);
                r.right = r.right.max(b.right);
                r.bottom = r.bottom.max(b.bottom);
            }
        }
    }
}
