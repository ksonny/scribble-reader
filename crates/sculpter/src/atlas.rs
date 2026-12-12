use std::marker::PhantomData;

use image::Pixel;
use tiny_skia::IntSize;
use tiny_skia::Mask;

pub const ATLAS_GROWTH_SIZE: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasVersion(u64);

#[derive(Debug)]
pub struct AtlasImage<P = image::Luma<u8>> {
	width: u32,
	height: u32,
	pixels: Vec<u8>,
	version: u64,
	_phantom: PhantomData<P>,
}

impl Default for AtlasImage {
	fn default() -> Self {
		Self::empty()
	}
}

#[derive(Debug, thiserror::Error)]
pub enum AtlasGrowError {
	#[error("Failed to resize atlas texture")]
	ResizeAtlasTextureFailed,
}

impl AtlasImage<image::Luma<u8>> {
	pub fn empty() -> Self {
		Self {
			width: 0,
			height: 0,
			pixels: Vec::new(),
			version: 0,
			_phantom: PhantomData,
		}
	}

	pub fn version(&self) -> AtlasVersion {
		AtlasVersion(self.version)
	}

	pub fn bump_version(&mut self) {
		self.version += 1;
	}

	pub fn height(&self) -> u32 {
		self.height
	}

	pub fn width(&self) -> u32 {
		self.width
	}

	pub fn as_raw(&self) -> &[u8] {
		&self.pixels
	}

	pub fn grow(&mut self, width: u32, height: u32) -> Result<(), AtlasGrowError> {
		let w0 = self.width;
		let h0 = self.height;
		if w0 == width && h0 == height {
			return Ok(());
		}
		debug_assert!(w0 < width);
		debug_assert!(h0 < height);
		let p0 = image::Luma::<u8>::CHANNEL_COUNT as usize;
		let new_len = (width * height) as usize * p0;
		self.width = width;
		self.height = height;
		self.pixels.resize(new_len, 0u8);
		if w0 > 0 && h0 > 0 {
			// Align data with new width, ignoring first line as its in correct place
			let mut buf = vec![0u8; w0 as usize];
			let row_len = w0 as usize * p0;
			for h in (1..h0).rev() {
				let s_start = (h * w0) as usize * p0;
				let s_end = s_start + row_len;
				let t_start = (h * width) as usize * p0;
				let t_end = t_start + row_len;

				// Copy old row data to buf
				buf.copy_from_slice(&self.pixels[s_start..s_end]);
				// Copy row data to new position
				self.pixels[t_start..t_end].copy_from_slice(&buf);
				// Clear non-overwritten pixels
				self.pixels[s_start..t_start.min(s_end)].fill(0u8);
			}
		}

		Ok(())
	}
}

#[derive(Debug, thiserror::Error)]
pub enum AtlasCropError {
	#[error("Failed to create image from slice")]
	CreateImage,
}

type GrayImageSlice<'a> = image::ImageBuffer<image::Luma<u8>, &'a mut [u8]>;

impl AtlasImage<image::Luma<u8>> {
	pub fn with_crop<T, F: FnOnce(image::SubImage<&mut GrayImageSlice>) -> T>(
		&mut self,
		rect: &etagere::Rectangle,
		inner: F,
	) -> Result<T, AtlasCropError> {
		use image::GenericImage as _;

		let x = rect.min.x as u32;
		let y = rect.min.y as u32;
		let width = rect.width() as u32;
		let height = rect.height() as u32;
		let mut image =
			GrayImageSlice::from_raw(self.width, self.height, self.pixels.as_mut_slice())
				.ok_or(AtlasCropError::CreateImage)?;

		Ok(inner(image.sub_image(x, y, width, height)))
	}
}

#[derive(Debug, thiserror::Error)]
pub enum AtlasMaskError {
	#[error("Failed to create mask")]
	CreateMask,
}

impl AtlasImage<image::Luma<u8>> {
	pub fn with_mask<T, F: FnOnce(&mut tiny_skia::Mask) -> T>(
		&mut self,
		inner: F,
	) -> Result<T, AtlasMaskError> {
		let pixels = std::mem::take(&mut self.pixels);
		let mut mask = Mask::from_vec(
			pixels,
			IntSize::from_wh(self.width, self.height).ok_or(AtlasMaskError::CreateMask)?,
		)
		.ok_or(AtlasMaskError::CreateMask)?;
		let result = inner(&mut mask);
		self.pixels = mask.take();
		Ok(result)
	}
}

#[cfg(test)]
mod tests {
	use crate::AtlasImage;
	use crate::atlas::AtlasGrowError;

	#[test]
	fn test_atlas_growth() -> Result<(), AtlasGrowError> {
		let mut atlas = AtlasImage::default();

		let width = atlas.width() + 512;
		let height = atlas.height() + 512;
		atlas.grow(width, height)?;
		assert_eq!(width, atlas.width(), "Unexpected new width");
		assert_eq!(height, atlas.height(), "Unexpected new height");

		let width = atlas.width() + 512;
		let height = atlas.height() + 512;
		atlas.grow(width, height)?;
		assert_eq!(width, atlas.width(), "Unexpected new width");
		assert_eq!(height, atlas.height(), "Unexpected new height");

		Ok(())
	}
}
