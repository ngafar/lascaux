use std::collections::HashSet;
use std::mem::size_of;
use std::num::NonZeroU32;
use std::sync::Arc;

use thiserror::Error;

/// The largest pixel count a document, raster, or PNG canvas may hold.
///
/// Exceeding it returns [`DocumentError::TooManyPixels`] or
/// [`crate::PngError::TooManyPixels`].
pub const MAX_PIXELS: u64 = 64_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DocumentError {
    #[error("canvas width and height must both be non-zero")]
    ZeroDimension,
    #[error("canvas exceeds 64_000_000 pixels")]
    TooManyPixels,
    #[error("opacity must be from 0.0 through 1.0")]
    InvalidOpacity,
    #[error("blur radius must be finite and at least 0.0")]
    InvalidRadius,
    #[error("blur is too large to run")]
    ExcessiveBlur,
    #[error("layer id is not in this document")]
    MissingLayer,
    #[error("coordinate is outside the canvas")]
    OutsideCanvas,
    #[error("the document must keep one layer")]
    LastLayer,
    #[error("layer name must not be empty")]
    EmptyName,
    #[error("layer index is outside the stack")]
    LayerIndex,
    #[error("raster width, height, and pixel count do not match")]
    InvalidRaster,
    #[error("raster does not intersect the canvas")]
    RasterOutsideCanvas,
    #[error("stored layers are invalid")]
    InvalidLayers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
}

/// Opacity in the closed unit interval. NaN is not a value of this type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opacity(f32);

impl Opacity {
    pub const OPAQUE: Self = Self(1.0);

    pub fn new(value: f32) -> Result<Self, DocumentError> {
        if (0.0..=1.0).contains(&value) {
            Ok(Self(value))
        } else {
            Err(DocumentError::InvalidOpacity)
        }
    }

    pub fn value(self) -> f32 {
        self.0
    }
}

/// Identity of a layer inside one document. Not a coordinate and not an opacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(u64);

impl LayerId {
    /// Integer stored for this id in commands and layer listings.
    pub fn raw(self) -> u64 {
        self.0
    }

    /// Id from the integer stored in commands and layer listings.
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

pub(crate) struct StoredLayer {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: Opacity,
    pub pixels: Vec<Rgba>,
}

pub(crate) struct StoredLayerRef<'a> {
    pub id: LayerId,
    pub name: &'a str,
    pub visible: bool,
    pub opacity: Opacity,
    pub pixels: &'a [Rgba],
}

/// One layer and the shared pixel allocation it uses.
///
/// [`LayerShare::buffer`] is equal when two layers, including layers in undo
/// states, still share the same pixel allocation.
pub struct LayerShare<'a> {
    pub id: LayerId,
    pub name: &'a str,
    pub visible: bool,
    pub opacity: Opacity,
    pub pixels: &'a [Rgba],
    pub buffer: usize,
}

/// A layer rebuilt from a shared pixel allocation.
pub struct SharedLayer {
    pub id: LayerId,
    pub name: String,
    pub visible: bool,
    pub opacity: Opacity,
    pub pixels: Arc<Vec<Rgba>>,
}

pub(crate) enum StoredDocumentError {
    Canvas,
    Empty,
    DuplicateId,
    IdNotBelowHighWater,
    EmptyName,
    PixelCount,
}

#[derive(Clone, Debug)]
struct Layer {
    id: LayerId,
    name: String,
    visible: bool,
    opacity: Opacity,
    pixels: Arc<Vec<Rgba>>,
}

#[derive(Clone, Debug)]
pub struct Document {
    width: NonZeroU32,
    height: NonZeroU32,
    next_id: u64,
    layers: Vec<Layer>,
}

impl Document {
    /// Creates a document with one visible, fully opaque layer named `Layer 1`.
    ///
    /// The layer is filled with transparent black. Its id is the first id this document issues.
    /// A side of 0 returns [`DocumentError::ZeroDimension`]. More than 64_000_000 pixels returns [`DocumentError::TooManyPixels`].
    pub fn new(width: u32, height: u32) -> Result<Self, DocumentError> {
        let (width, height, len) = canvas(width, height)?;
        let mut document = Self {
            width,
            height,
            next_id: 1,
            layers: Vec::new(),
        };
        document.push_layer(vec![Rgba::TRANSPARENT; len]);
        Ok(document)
    }

    /// Builds a document whose only layer holds `pixels` in row-major order.
    ///
    /// The layer is visible, fully opaque, and named `Layer 1`.
    /// `pixels.len()` must equal the canvas area. A side of 0 returns
    /// [`DocumentError::ZeroDimension`]. More than 64_000_000 pixels returns
    /// [`DocumentError::TooManyPixels`] before the layer is stored.
    pub(crate) fn from_rgba(
        width: u32,
        height: u32,
        pixels: Vec<Rgba>,
    ) -> Result<Self, DocumentError> {
        let (width, height, len) = canvas(width, height)?;
        debug_assert_eq!(pixels.len(), len);
        let mut document = Self {
            width,
            height,
            next_id: 1,
            layers: Vec::new(),
        };
        document.push_layer(pixels);
        Ok(document)
    }

    pub fn width(&self) -> u32 {
        self.width.get()
    }

    pub fn height(&self) -> u32 {
        self.height.get()
    }

    pub fn layer_ids(&self) -> impl Iterator<Item = LayerId> + '_ {
        self.layers.iter().map(|layer| layer.id)
    }

    /// Appends a visible, fully opaque, transparent layer and returns its id.
    ///
    /// Existing ids stay the same. The new name is `Layer N` for the layer's place in the stack.
    pub fn add_layer(&mut self) -> LayerId {
        let len = self.layers[0].pixels.len();
        self.push_layer(vec![Rgba::TRANSPARENT; len])
    }

    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    /// [`DocumentError::LastLayer`] means it is the only layer, and the document stays as it was.
    pub fn delete_layer(&mut self, id: LayerId) -> Result<(), DocumentError> {
        let index = self.layer_index(id)?;
        if self.layers.len() == 1 {
            return Err(DocumentError::LastLayer);
        }
        self.layers.remove(index);
        Ok(())
    }

    /// Inserts a copy one place above the source and returns the new id.
    ///
    /// The copy is named `{name} copy`. It keeps the source visibility, opacity, and pixel buffer.
    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    pub fn duplicate_layer(&mut self, id: LayerId) -> Result<LayerId, DocumentError> {
        let index = self.layer_index(id)?;
        let name = format!("{} copy", self.layers[index].name);
        let visible = self.layers[index].visible;
        let opacity = self.layers[index].opacity;
        let pixels = Arc::clone(&self.layers[index].pixels);
        let copy_id = self.allocate_id();
        self.layers.insert(
            index + 1,
            Layer {
                id: copy_id,
                name,
                visible,
                opacity,
                pixels,
            },
        );
        Ok(copy_id)
    }

    /// Inserts one visible, fully opaque layer immediately above `above` and returns its id.
    ///
    /// `pixels` is row-major. Source pixel `(0, 0)` lands at document `(x, y)`.
    /// A pixel that lands inside the canvas is copied unchanged, including color under alpha 0.
    /// A pixel that lands outside is dropped. The canvas size stays the same.
    /// An empty `name` returns [`DocumentError::EmptyName`].
    /// A side of 0, or a pixel count other than `width * height`, returns [`DocumentError::InvalidRaster`].
    /// More than 64_000_000 source pixels returns [`DocumentError::TooManyPixels`].
    /// [`DocumentError::MissingLayer`] means `above` is not in this document.
    /// [`DocumentError::RasterOutsideCanvas`] means the source misses the canvas.
    /// Failure leaves the document as it was.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_raster_layer(
        &mut self,
        above: LayerId,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        pixels: &[Rgba],
        name: &str,
    ) -> Result<LayerId, DocumentError> {
        if name.is_empty() {
            return Err(DocumentError::EmptyName);
        }
        if width == 0 || height == 0 {
            return Err(DocumentError::InvalidRaster);
        }
        let area = u128::from(width) * u128::from(height);
        if area > u128::from(MAX_PIXELS) {
            return Err(DocumentError::TooManyPixels);
        }
        let Some(source_len) = usize::try_from(area).ok() else {
            return Err(DocumentError::TooManyPixels);
        };
        if pixels.len() != source_len {
            return Err(DocumentError::InvalidRaster);
        }
        let above_index = self.layer_index(above)?;
        let origin_x = i64::from(x);
        let origin_y = i64::from(y);
        let end_x = origin_x + i64::from(width);
        let end_y = origin_y + i64::from(height);
        let canvas_w = i64::from(self.width.get());
        let canvas_h = i64::from(self.height.get());
        if end_x <= 0 || end_y <= 0 || origin_x >= canvas_w || origin_y >= canvas_h {
            return Err(DocumentError::RasterOutsideCanvas);
        }

        let copy_x0 = origin_x.max(0);
        let copy_y0 = origin_y.max(0);
        let copy_x1 = end_x.min(canvas_w);
        let copy_y1 = end_y.min(canvas_h);
        let mut buffer = vec![Rgba::TRANSPARENT; self.layers[0].pixels.len()];
        for dest_y in copy_y0..copy_y1 {
            for dest_x in copy_x0..copy_x1 {
                let source_x = (dest_x - origin_x) as u32;
                let source_y = (dest_y - origin_y) as u32;
                let source_index = pixel_offset(width, source_x, source_y);
                let dest_index = pixel_offset(self.width.get(), dest_x as u32, dest_y as u32);
                buffer[dest_index] = pixels[source_index];
            }
        }
        let id = self.allocate_id();
        self.layers.insert(
            above_index + 1,
            Layer {
                id,
                name: name.to_string(),
                visible: true,
                opacity: Opacity::OPAQUE,
                pixels: Arc::new(buffer),
            },
        );
        Ok(id)
    }

    /// Sets the layer name to `name` as given.
    ///
    /// An empty name returns [`DocumentError::EmptyName`] and the stored name stays.
    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    pub fn rename_layer(&mut self, id: LayerId, name: &str) -> Result<(), DocumentError> {
        let index = self.layer_index(id)?;
        if name.is_empty() {
            return Err(DocumentError::EmptyName);
        }
        self.layers[index].name = name.to_string();
        Ok(())
    }

    /// Moves the layer so it sits at `index`, where 0 is the bottom.
    ///
    /// The same index leaves the stack as it was.
    /// [`DocumentError::LayerIndex`] means `index` is past the last layer.
    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    pub fn move_layer(&mut self, id: LayerId, index: usize) -> Result<(), DocumentError> {
        let from = self.layer_index(id)?;
        if index >= self.layers.len() {
            return Err(DocumentError::LayerIndex);
        }
        if from == index {
            return Ok(());
        }
        let layer = self.layers.remove(from);
        self.layers.insert(index, layer);
        Ok(())
    }

    /// Returns the layer name, or [`DocumentError::MissingLayer`].
    pub fn layer_name(&self, id: LayerId) -> Result<&str, DocumentError> {
        let index = self.layer_index(id)?;
        Ok(self.layers[index].name.as_str())
    }

    /// Returns whether the layer is visible, or [`DocumentError::MissingLayer`].
    pub fn is_visible(&self, id: LayerId) -> Result<bool, DocumentError> {
        let index = self.layer_index(id)?;
        Ok(self.layers[index].visible)
    }

    /// Returns the layer opacity, or [`DocumentError::MissingLayer`].
    pub fn opacity(&self, id: LayerId) -> Result<Opacity, DocumentError> {
        let index = self.layer_index(id)?;
        Ok(self.layers[index].opacity)
    }

    /// Sets the layer opacity, or returns [`DocumentError::MissingLayer`].
    pub fn set_opacity(&mut self, id: LayerId, opacity: Opacity) -> Result<(), DocumentError> {
        let index = self.layer_index(id)?;
        self.layers[index].opacity = opacity;
        Ok(())
    }

    /// Sets whether the layer is visible, or returns [`DocumentError::MissingLayer`].
    pub fn set_visible(&mut self, id: LayerId, visible: bool) -> Result<(), DocumentError> {
        let index = self.layer_index(id)?;
        self.layers[index].visible = visible;
        Ok(())
    }

    /// Reads one pixel.
    ///
    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    /// `Ok(None)` means the coordinate is outside the canvas.
    pub fn pixel(&self, id: LayerId, x: u32, y: u32) -> Result<Option<Rgba>, DocumentError> {
        let layer = self.layer_index(id)?;
        let Some(index) = self.pixel_index(x, y) else {
            return Ok(None);
        };
        Ok(Some(self.layers[layer].pixels[index]))
    }

    /// Writes one pixel.
    ///
    /// [`DocumentError::MissingLayer`] means the id is not in this document.
    /// [`DocumentError::OutsideCanvas`] means the coordinate is outside the canvas, and the stored pixel stays as it was.
    pub fn set_pixel(
        &mut self,
        id: LayerId,
        x: u32,
        y: u32,
        pixel: Rgba,
    ) -> Result<(), DocumentError> {
        let layer = self.layer_index(id)?;
        let Some(index) = self.pixel_index(x, y) else {
            return Err(DocumentError::OutsideCanvas);
        };
        Arc::make_mut(&mut self.layers[layer].pixels)[index] = pixel;
        Ok(())
    }

    /// Every stored layer id is below this value. Undo and redo keep the higher mark.
    pub fn next_layer_id(&self) -> u64 {
        self.next_id
    }

    pub fn raise_next_layer_id(&mut self, next_id: u64) {
        if next_id > self.next_id {
            self.next_id = next_id;
        }
    }

    /// `layers` is ordered from bottom to top.
    pub(crate) fn from_stored(
        width: u32,
        height: u32,
        next_id: u64,
        layers: Vec<StoredLayer>,
    ) -> Result<Self, StoredDocumentError> {
        let (width, height, len) =
            canvas(width, height).map_err(|_| StoredDocumentError::Canvas)?;
        if layers.is_empty() {
            return Err(StoredDocumentError::Empty);
        }
        let mut seen = HashSet::new();
        for layer in &layers {
            if !seen.insert(layer.id) {
                return Err(StoredDocumentError::DuplicateId);
            }
            if layer.id.raw() >= next_id {
                return Err(StoredDocumentError::IdNotBelowHighWater);
            }
            if layer.name.is_empty() {
                return Err(StoredDocumentError::EmptyName);
            }
            if layer.pixels.len() != len {
                return Err(StoredDocumentError::PixelCount);
            }
        }
        Ok(Self {
            width,
            height,
            next_id,
            layers: layers
                .into_iter()
                .map(|layer| Layer {
                    id: layer.id,
                    name: layer.name,
                    visible: layer.visible,
                    opacity: layer.opacity,
                    pixels: Arc::new(layer.pixels),
                })
                .collect(),
        })
    }

    /// Layers from bottom to top, with the identity of each shared pixel buffer.
    pub fn layer_shares(&self) -> impl Iterator<Item = LayerShare<'_>> + '_ {
        self.layers.iter().map(|layer| LayerShare {
            id: layer.id,
            name: layer.name.as_str(),
            visible: layer.visible,
            opacity: layer.opacity,
            pixels: layer.pixels.as_slice(),
            buffer: Arc::as_ptr(&layer.pixels) as usize,
        })
    }

    /// Rebuilds a document from shared layer allocations.
    ///
    /// Layers are ordered bottom to top. Every id is below `next_id`. Pixel
    /// allocations may be shared across layers and with other documents.
    pub fn from_shared_layers(
        width: u32,
        height: u32,
        next_id: u64,
        layers: Vec<SharedLayer>,
    ) -> Result<Self, DocumentError> {
        let (width, height, len) = canvas(width, height)?;
        if layers.is_empty() || next_id == 0 {
            return Err(DocumentError::InvalidLayers);
        }
        let mut seen = HashSet::new();
        for layer in &layers {
            if !seen.insert(layer.id) || layer.id.raw() >= next_id {
                return Err(DocumentError::InvalidLayers);
            }
            if layer.name.is_empty() {
                return Err(DocumentError::EmptyName);
            }
            if layer.pixels.len() != len {
                return Err(DocumentError::InvalidLayers);
            }
        }
        Ok(Self {
            width,
            height,
            next_id,
            layers: layers
                .into_iter()
                .map(|layer| Layer {
                    id: layer.id,
                    name: layer.name,
                    visible: layer.visible,
                    opacity: layer.opacity,
                    pixels: layer.pixels,
                })
                .collect(),
        })
    }

    pub(crate) fn stored_layers(&self) -> impl Iterator<Item = StoredLayerRef<'_>> + '_ {
        self.layers.iter().map(|layer| StoredLayerRef {
            id: layer.id,
            name: layer.name.as_str(),
            visible: layer.visible,
            opacity: layer.opacity,
            pixels: layer.pixels.as_slice(),
        })
    }

    pub(crate) fn edit_layer_pixels(
        &self,
        id: LayerId,
        edit: impl FnOnce(&mut [Rgba]),
    ) -> Result<Self, DocumentError> {
        let index = self.layer_index(id)?;
        let mut next = self.clone();
        let pixels = Arc::make_mut(&mut next.layers[index].pixels);
        edit(pixels.as_mut_slice());
        Ok(next)
    }

    pub(crate) fn edit_layer_pixels_mut(
        &mut self,
        id: LayerId,
        edit: impl FnOnce(&mut [Rgba]),
    ) -> Result<(), DocumentError> {
        let index = self.layer_index(id)?;
        let pixels = Arc::make_mut(&mut self.layers[index].pixels);
        edit(pixels.as_mut_slice());
        Ok(())
    }

    pub(crate) fn layer_pixels_addr(&self, id: LayerId) -> Result<usize, DocumentError> {
        let index = self.layer_index(id)?;
        Ok(Arc::as_ptr(&self.layers[index].pixels) as usize)
    }

    pub(crate) fn composite_rect_rgba8(&self, x: u32, y: u32, width: u32, height: u32) -> Vec<u8> {
        let canvas_width = self.width.get() as usize;
        let mut bytes = vec![0; width as usize * height as usize * 4];
        for row in 0..height as usize {
            for col in 0..width as usize {
                let index = (y as usize + row) * canvas_width + x as usize + col;
                let mut pixel = Rgba::TRANSPARENT;
                for layer in &self.layers {
                    if !layer.visible {
                        continue;
                    }
                    pixel = source_over(pixel, layer.pixels[index], layer.opacity.value());
                }
                let dest = (row * width as usize + col) * 4;
                bytes[dest] = pixel.r;
                bytes[dest + 1] = pixel.g;
                bytes[dest + 2] = pixel.b;
                bytes[dest + 3] = pixel.a;
            }
        }
        bytes
    }

    /// Display composite with one raster inserted above `above`.
    ///
    /// Layers from the bottom through `above` are painted first, then `overlay`
    /// at `opacity`, then the layers above `above`. Hidden layers are skipped.
    /// The document is not changed. `overlay` is row-major RGBA for the whole
    /// canvas. `opacity` is from 0.0 through 1.0.
    pub fn composite_with_insert(
        &self,
        above: LayerId,
        overlay: &[[u8; 4]],
        opacity: f32,
    ) -> Result<Vec<u8>, DocumentError> {
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
            return Err(DocumentError::InvalidOpacity);
        }
        let len = self.layers[0].pixels.len();
        if overlay.len() != len {
            return Err(DocumentError::InvalidRaster);
        }
        let above_index = self.layer_index(above)?;
        let mut pixels = vec![Rgba::TRANSPARENT; len];
        for layer in &self.layers[..=above_index] {
            composite_layer(&mut pixels, layer);
        }
        if opacity > 0.0 {
            for (dst, src) in pixels.iter_mut().zip(overlay.iter()) {
                let src = Rgba {
                    r: src[0],
                    g: src[1],
                    b: src[2],
                    a: src[3],
                };
                *dst = source_over(*dst, src, opacity);
            }
        }
        for layer in &self.layers[above_index + 1..] {
            composite_layer(&mut pixels, layer);
        }
        let mut bytes = Vec::with_capacity(len * 4);
        for pixel in pixels {
            bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
        Ok(bytes)
    }

    fn allocate_id(&mut self) -> LayerId {
        let id = LayerId(self.next_id);
        self.next_id += 1;
        id
    }

    fn push_layer(&mut self, pixels: Vec<Rgba>) -> LayerId {
        let id = self.allocate_id();
        let ordinal = self.layers.len() + 1;
        self.layers.push(Layer {
            id,
            name: format!("Layer {ordinal}"),
            visible: true,
            opacity: Opacity::OPAQUE,
            pixels: Arc::new(pixels),
        });
        id
    }

    /// Flattens visible layers from bottom to top into 8-bit RGBA bytes.
    ///
    /// A hidden layer is skipped. A visible layer uses source-over with its opacity
    /// and each pixel's alpha. One visible, fully opaque layer copies its pixels.
    pub fn composite_rgba8(&self) -> Vec<u8> {
        let len = self.layers[0].pixels.len();
        let mut pixels = vec![Rgba::TRANSPARENT; len];
        for layer in &self.layers {
            if !layer.visible {
                continue;
            }
            let opacity = layer.opacity.value();
            for (dst, src) in pixels.iter_mut().zip(layer.pixels.iter()) {
                *dst = source_over(*dst, *src, opacity);
            }
        }
        let mut bytes = Vec::with_capacity(len * 4);
        for pixel in pixels {
            bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
        bytes
    }

    fn layer_index(&self, id: LayerId) -> Result<usize, DocumentError> {
        self.layers
            .iter()
            .position(|layer| layer.id == id)
            .ok_or(DocumentError::MissingLayer)
    }

    fn pixel_index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width.get() || y >= self.height.get() {
            return None;
        }
        let width = usize::try_from(self.width.get()).ok()?;
        let x = usize::try_from(x).ok()?;
        let y = usize::try_from(y).ok()?;
        y.checked_mul(width)?.checked_add(x)
    }
}

pub(crate) fn canvas(
    width: u32,
    height: u32,
) -> Result<(NonZeroU32, NonZeroU32, usize), DocumentError> {
    let Some(width) = NonZeroU32::new(width) else {
        return Err(DocumentError::ZeroDimension);
    };
    let Some(height) = NonZeroU32::new(height) else {
        return Err(DocumentError::ZeroDimension);
    };
    let pixels = u128::from(width.get()) * u128::from(height.get());
    if pixels > u128::from(MAX_PIXELS) {
        return Err(DocumentError::TooManyPixels);
    }
    let len = usize::try_from(pixels).map_err(|_| DocumentError::TooManyPixels)?;
    Ok((width, height, len))
}

/// Returns a new document scaled to `width` by `height` with nearest-neighbor sampling.
///
/// Output pixel `(x, y)` reads the source pixel at
/// `(x * src_width / dst_width, y * src_height / dst_height)`,
/// with each product computed in `u64`.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
/// A side of 0 returns [`DocumentError::ZeroDimension`].
/// More than 64_000_000 pixels returns [`DocumentError::TooManyPixels`]
/// before a pixel buffer is allocated.
pub fn resize(document: &Document, width: u32, height: u32) -> Result<Document, DocumentError> {
    let (width, height, len) = canvas(width, height)?;
    let src_width = document.width.get();
    let src_height = document.height.get();
    Ok(map_layers(document, width, height, |pixels| {
        resize_pixels(
            pixels,
            src_width,
            src_height,
            width.get(),
            height.get(),
            len,
        )
    }))
}

/// Returns a new document rotated clockwise by `quarter_turns` quarter turns.
///
/// The count is taken modulo 4. Zero turns keep the pixels.
/// One turn swaps width with height and writes source `(x, y)` to `(old_height - 1 - y, x)`.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
pub fn rotate_clockwise(document: &Document, quarter_turns: u32) -> Document {
    let turns = quarter_turns % 4;
    if turns == 0 {
        return document.clone();
    }
    let src_width = document.width.get();
    let src_height = document.height.get();
    let (width, height) = if turns.is_multiple_of(2) {
        (document.width, document.height)
    } else {
        (document.height, document.width)
    };
    map_layers(document, width, height, |pixels| {
        rotate_pixels(pixels, src_width, src_height, turns)
    })
}

const MAX_BLUR_RADIUS: f32 = 65_536.0;
const MAX_BLUR_SAMPLES: u64 = 256_000_000;
const BLUR_PASSES: u64 = 2;

/// Returns a new document with every layer blurred by a Gaussian of `radius` pixels.
///
/// `NaN`, infinities, and negative values return [`DocumentError::InvalidRadius`].
/// A radius above 65_536, or more than 256_000_000 kernel samples across both
/// passes and every layer, returns [`DocumentError::ExcessiveBlur`] before a
/// buffer is allocated.
/// Radius 0 keeps the pixels. A positive radius uses `sigma = radius / 3`
/// and a normalized kernel of `ceil(radius)` pixels on each side. Samples past
/// the edge repeat the edge pixel.
/// Stored pixels are straight 8-bit channels. The blur filters those channel
/// numbers as stored, with no linear-light conversion.
/// It multiplies red, green, and blue by alpha. It blurs those products and
/// the alpha. It divides red, green, and blue by the blurred alpha. Output
/// alpha 0 is stored as transparent black, with every channel 0.
/// Each channel is rounded to the nearest `u8` and clamped to 0 through 255.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
pub fn gaussian_blur(document: &Document, radius: f32) -> Result<Document, DocumentError> {
    if !(radius.is_finite() && radius >= 0.0) {
        return Err(DocumentError::InvalidRadius);
    }
    if radius == 0.0 {
        return Ok(document.clone());
    }
    ensure_blur_budget(document, radius)?;
    let weights = gaussian_weights(radius);
    let width = document.width.get();
    let height = document.height.get();
    Ok(map_layers(
        document,
        document.width,
        document.height,
        |pixels| {
            let horizontal = blur_horizontal(pixels, width, height, &weights);
            blur_vertical(&horizontal, width, height, &weights)
        },
    ))
}

/// Pixel bytes stored by `retained` and not by `current`.
///
/// One shared allocation counts once. `None` means the total overflowed `u64`.
pub fn retained_pixel_bytes(current: &Document, retained: &[&Document]) -> Option<u64> {
    let mut seen: HashSet<*const Vec<Rgba>> = current
        .layers
        .iter()
        .map(|layer| Arc::as_ptr(&layer.pixels))
        .collect();
    let mut total = 0u64;
    for document in retained {
        for layer in &document.layers {
            if !seen.insert(Arc::as_ptr(&layer.pixels)) {
                continue;
            }
            let len = u64::try_from(layer.pixels.len()).ok()?;
            let size = u64::try_from(size_of::<Rgba>()).ok()?;
            let bytes = len.checked_mul(size)?;
            total = checked_add_u64(total, bytes)?;
        }
    }
    Some(total)
}

fn checked_add_u64(left: u64, right: u64) -> Option<u64> {
    left.checked_add(right)
}

fn map_layers(
    document: &Document,
    width: NonZeroU32,
    height: NonZeroU32,
    mut render: impl FnMut(&[Rgba]) -> Vec<Rgba>,
) -> Document {
    Document {
        width,
        height,
        next_id: document.next_id,
        layers: document
            .layers
            .iter()
            .map(|layer| Layer {
                id: layer.id,
                name: layer.name.clone(),
                visible: layer.visible,
                opacity: layer.opacity,
                pixels: Arc::new(render(layer.pixels.as_slice())),
            })
            .collect(),
    }
}

fn nearest_source(dst_coord: u32, src_extent: u32, dst_extent: u32) -> u32 {
    (u64::from(dst_coord) * u64::from(src_extent) / u64::from(dst_extent)) as u32
}

fn resize_pixels(
    src: &[Rgba],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    len: usize,
) -> Vec<Rgba> {
    let mut dst = Vec::with_capacity(len);
    for y in 0..dst_height {
        let src_y = nearest_source(y, src_height, dst_height);
        for x in 0..dst_width {
            let src_x = nearest_source(x, src_width, dst_width);
            dst.push(src[pixel_offset(src_width, src_x, src_y)]);
        }
    }
    debug_assert_eq!(dst.len(), len);
    dst
}

fn rotate_pixels(src: &[Rgba], src_width: u32, src_height: u32, turns: u32) -> Vec<Rgba> {
    debug_assert!(turns < 4);
    let (dst_width, dst_height) = if turns.is_multiple_of(2) {
        (src_width, src_height)
    } else {
        (src_height, src_width)
    };
    let mut dst = Vec::with_capacity(src.len());
    for y in 0..dst_height {
        for x in 0..dst_width {
            let (sx, sy) = match turns {
                1 => (y, src_height - 1 - x),
                2 => (src_width - 1 - x, src_height - 1 - y),
                3 => (src_width - 1 - y, x),
                _ => (x, y),
            };
            dst.push(src[pixel_offset(src_width, sx, sy)]);
        }
    }
    dst
}

fn ensure_blur_budget(document: &Document, radius: f32) -> Result<(), DocumentError> {
    if radius > MAX_BLUR_RADIUS {
        return Err(DocumentError::ExcessiveBlur);
    }
    let half = radius.ceil() as u64;
    let taps = half * 2 + 1;
    let layers = u64::try_from(document.layers.len()).map_err(|_| DocumentError::ExcessiveBlur)?;
    let samples = u64::from(document.width.get())
        .checked_mul(u64::from(document.height.get()))
        .and_then(|pixels| pixels.checked_mul(layers))
        .and_then(|pixels| pixels.checked_mul(taps))
        .and_then(|pixels| pixels.checked_mul(BLUR_PASSES))
        .ok_or(DocumentError::ExcessiveBlur)?;
    if samples > MAX_BLUR_SAMPLES {
        return Err(DocumentError::ExcessiveBlur);
    }
    Ok(())
}

fn gaussian_weights(radius: f32) -> Vec<f32> {
    let half = radius.ceil() as usize;
    let sigma = radius / 3.0;
    let two_sigma_sq = 2.0 * sigma * sigma;
    let mut weights = Vec::with_capacity(half * 2 + 1);
    for k in -(half as i64)..=half as i64 {
        let weight = if two_sigma_sq > 0.0 {
            let distance = k as f32;
            (-distance * distance / two_sigma_sq).exp()
        } else if k == 0 {
            1.0
        } else {
            0.0
        };
        weights.push(weight);
    }
    let sum: f32 = weights.iter().sum();
    for weight in &mut weights {
        *weight /= sum;
    }
    weights
}

fn blur_horizontal(src: &[Rgba], width: u32, height: u32, weights: &[f32]) -> Vec<[f32; 4]> {
    let half = (weights.len() / 2) as i64;
    let mut dst = vec![[0.0; 4]; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = [0.0; 4];
            for (step, weight) in weights.iter().enumerate() {
                let k = step as i64 - half;
                let sx = clamp_to_extent(i64::from(x) + k, width);
                let sample = premultiplied_channels(src[pixel_offset(width, sx, y)]);
                for (channel, sample) in acc.iter_mut().zip(sample) {
                    *channel += sample * *weight;
                }
            }
            dst[pixel_offset(width, x, y)] = acc;
        }
    }
    dst
}

fn blur_vertical(src: &[[f32; 4]], width: u32, height: u32, weights: &[f32]) -> Vec<Rgba> {
    let half = (weights.len() / 2) as i64;
    let mut dst = vec![Rgba::TRANSPARENT; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = [0.0; 4];
            for (step, weight) in weights.iter().enumerate() {
                let k = step as i64 - half;
                let sy = clamp_to_extent(i64::from(y) + k, height);
                let sample = src[pixel_offset(width, x, sy)];
                for (channel, sample) in acc.iter_mut().zip(sample) {
                    *channel += sample * *weight;
                }
            }
            dst[pixel_offset(width, x, y)] = straight_from_premultiplied(acc);
        }
    }
    dst
}

fn premultiplied_channels(pixel: Rgba) -> [f32; 4] {
    let coverage = f32::from(pixel.a) / 255.0;
    [
        f32::from(pixel.r) * coverage,
        f32::from(pixel.g) * coverage,
        f32::from(pixel.b) * coverage,
        f32::from(pixel.a),
    ]
}

fn straight_from_premultiplied(channels: [f32; 4]) -> Rgba {
    let alpha = round_channel(channels[3]);
    if alpha == 0 {
        return Rgba::TRANSPARENT;
    }
    let scale = 255.0 / channels[3];
    Rgba {
        r: round_channel(channels[0] * scale),
        g: round_channel(channels[1] * scale),
        b: round_channel(channels[2] * scale),
        a: alpha,
    }
}

pub(crate) fn round_channel(value: f32) -> u8 {
    let rounded = value.round();
    if rounded <= 0.0 {
        0
    } else if rounded >= 255.0 {
        255
    } else {
        rounded as u8
    }
}

fn clamp_to_extent(coord: i64, extent: u32) -> u32 {
    if coord <= 0 {
        0
    } else if coord >= i64::from(extent) {
        extent.saturating_sub(1)
    } else {
        coord as u32
    }
}

fn pixel_offset(width: u32, x: u32, y: u32) -> usize {
    (y as usize) * (width as usize) + (x as usize)
}

fn composite_layer(pixels: &mut [Rgba], layer: &Layer) {
    if !layer.visible {
        return;
    }
    let opacity = layer.opacity.value();
    for (dst, src) in pixels.iter_mut().zip(layer.pixels.iter()) {
        *dst = source_over(*dst, *src, opacity);
    }
}

/// Straight-alpha source-over. `opacity` scales the source coverage.
///
/// `out_a = src_a + dst_a * (1 - src_a)`
/// `out_c = (src_c * src_a + dst_c * dst_a * (1 - src_a)) / out_a`
pub(crate) fn source_over(dst: Rgba, src: Rgba, opacity: f32) -> Rgba {
    if opacity == 0.0 || src.a == 0 {
        return dst;
    }
    if opacity == 1.0 && (dst.a == 0 || src.a == 255) {
        return src;
    }

    let src_a = f32::from(src.a) / 255.0 * opacity;
    let dst_a = f32::from(dst.a) / 255.0;
    let out_a = src_a + dst_a * (1.0 - src_a);
    if out_a == 0.0 {
        return Rgba::TRANSPARENT;
    }
    let keep = dst_a * (1.0 - src_a);
    let channel = |src_channel: u8, dst_channel: u8| {
        let mixed = (f32::from(src_channel) * src_a + f32::from(dst_channel) * keep) / out_a;
        round_channel(mixed)
    };
    Rgba {
        r: channel(src.r, dst.r),
        g: channel(src.g, dst.g),
        b: channel(src.b, dst.b),
        a: round_channel(out_a * 255.0),
    }
}

#[cfg(test)]
mod tests {
    use super::checked_add_u64;

    #[test]
    fn checked_add_u64_handles_overflow() {
        assert_eq!(checked_add_u64(u64::MAX, 1), None);
        assert_eq!(checked_add_u64(1, 2), Some(3));
    }
}
