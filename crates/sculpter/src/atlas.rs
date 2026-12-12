use image::GrayImage;
use image::Pixel;

pub const INITIAL_ATLAS_SIZE: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasVersion(u64);

#[derive(Debug)]
pub struct AtlasImage {
	inner: GrayImage,
	version: u64,
}

impl Default for AtlasImage {
	fn default() -> Self {
		Self {
			inner: GrayImage::new(INITIAL_ATLAS_SIZE, INITIAL_ATLAS_SIZE),
			version: 0,
		}
	}
}

#[derive(Debug, thiserror::Error)]
pub enum AtlasGrowError {
	#[error("Failed to resize atlas texture")]
	ResizeAtlasTextureFailed,
}

impl AtlasImage {
	pub fn version(&self) -> AtlasVersion {
		AtlasVersion(self.version)
	}

	pub fn bump_version(&mut self) {
		self.version += 1;
	}

	pub fn height(&self) -> u32 {
		self.inner.height()
	}

	pub fn width(&self) -> u32 {
		self.inner.width()
	}

	pub fn as_raw(&self) -> &[u8] {
		self.inner.as_raw()
	}

	pub fn grow(&mut self, width: u32, height: u32) -> Result<(), AtlasGrowError> {
		let w0 = self.inner.width();
		let h0 = self.inner.height();
		if w0 == width && h0 == height {
			return Ok(());
		}
		debug_assert!(w0 < width);
		debug_assert!(h0 < height);
		let p0 = image::Luma::<u8>::CHANNEL_COUNT as usize;
		let mut data = std::mem::take(&mut self.inner).into_raw();
		let new_len = (width * height) as usize * p0;
		data.resize(new_len, 0u8);
		// Align data with new width, ignoring first line as its in correct place
		let mut buf = vec![0u8; w0 as usize];
		let row_len = w0 as usize * p0;
		for h in (1..h0).rev() {
			let s_start = (h * w0) as usize * p0;
			let s_end = s_start + row_len;
			let t_start = (h * width) as usize * p0;
			let t_end = t_start + row_len;

			// Copy old row data to buf
			buf.copy_from_slice(&data[s_start..s_end]);
			// Copy row data to new position
			data[t_start..t_end].copy_from_slice(&buf);
			// Clear non-overwritten pixels
			data[s_start..t_start.min(s_end)].fill(0u8);
		}

		self.inner = GrayImage::from_raw(width, height, data)
			.ok_or(AtlasGrowError::ResizeAtlasTextureFailed)?;

		Ok(())
	}

	pub fn crop(&mut self, rect: &etagere::Rectangle) -> image::SubImage<&mut GrayImage> {
		let x = rect.min.x as u32;
		let y = rect.min.y as u32;
		let width = rect.width() as u32;
		let height = rect.height() as u32;
		image::imageops::crop(&mut self.inner, x, y, width, height)
	}
}

#[cfg(test)]
mod tests {
	use crate::AtlasImage;
	use crate::atlas::AtlasGrowError;

	#[test]
	fn atlas_grow() -> Result<(), AtlasGrowError> {
		let mut atlas = AtlasImage::default();
		let width = atlas.width() * 2;
		let height = atlas.height() * 2;
		assert!(width > 0 && height > 0, "Atlas initial size expected");
		atlas.grow(width, height)?;
		assert_eq!(width, atlas.width(), "Unexpected new width");
		assert_eq!(height, atlas.height(), "Unexpected new height");
		Ok(())
	}
}
