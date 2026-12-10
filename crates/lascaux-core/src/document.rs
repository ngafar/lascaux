use std::num::NonZeroU32;

use thiserror::Error;

const MAX_PIXELS: u64 = 64_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DocumentError {
    #[error("canvas width and height must both be non-zero")]
    ZeroDimension,
    #[error("canvas exceeds 64_000_000 pixels")]
    TooManyPixels,
    #[error("opacity must be from 0.0 through 1.0")]
    InvalidOpacity,
    #[error("layer id is not in this document")]
    MissingLayer,
    #[error("coordinate is outside the canvas")]
    OutsideCanvas,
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

#[derive(Clone, Debug)]
struct Layer {
    id: LayerId,
    name: String,
    visible: bool,
    opacity: Opacity,
    pixels: Vec<Rgba>,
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
        document.push_layer(len);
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
        self.push_layer(len)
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
        self.layers[layer].pixels[index] = pixel;
        Ok(())
    }

    fn push_layer(&mut self, len: usize) -> LayerId {
        let id = LayerId(self.next_id);
        self.next_id += 1;
        let ordinal = self.layers.len() + 1;
        self.layers.push(Layer {
            id,
            name: format!("Layer {ordinal}"),
            visible: true,
            opacity: Opacity::OPAQUE,
            pixels: vec![Rgba::TRANSPARENT; len],
        });
        id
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

fn canvas(width: u32, height: u32) -> Result<(NonZeroU32, NonZeroU32, usize), DocumentError> {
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
