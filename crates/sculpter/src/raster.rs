#![allow(dead_code)]
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::hash_map;

use bytemuck::ByteHash;
use bytemuck::NoUninit;
use etagere::Allocation;
use etagere::BucketedAtlasAllocator;
use etagere::size2;
use fixed::types::I10F6;
use fixed::types::I26F6;
use fixed::types::U10F6;
use skrifa::GlyphId16;
use skrifa::MetadataProvider;
use skrifa::OutlineGlyphCollection;
use skrifa::charmap::Charmap;
use skrifa::instance::LocationRef;
use skrifa::instance::Size;
use skrifa::outline::DrawSettings;
use skrifa::outline::OutlinePen;
use tiny_skia::Transform;

use crate::AtlasImage;
use crate::PT_PER_PX;
use crate::SculpterFontStack;
use crate::SculpterOptions;
use crate::ShapeFaceRef;
use crate::atlas::ATLAS_GROWTH_SIZE;

const ATLAS_MARGIN: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum SculpterRasterAddErrors {
	#[error("Failed to grow atlas")]
	GrowAtlasFailed,
}

#[derive(Debug, thiserror::Error)]
pub enum SculpterRasterWriteAtlasErrors {
	#[error("draw error: {0}")]
	Draw(#[from] skrifa::outline::DrawError),
	#[error("failed to grow atlas allocator")]
	AtlasAllocatorGrow,
	#[error("atlas grow error: {0}")]
	AtlasGrow(#[from] crate::atlas::AtlasGrowError),
	#[error("atlas mask error: {0}")]
	AtlasMask(#[from] crate::atlas::AtlasMaskError),
}

pub struct SculpterRasterFace<'font> {
	location: LocationRef<'font>,
	outlines: OutlineGlyphCollection<'font>,
	pixels_per_em: I26F6,
	#[cfg(debug_assertions)]
	charmap: Charmap<'font>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, NoUninit, ByteHash)]
pub struct GlyphKey {
	face_ref: ShapeFaceRef,
	glyph_id: u16,
	font_size: I10F6,
	sub_pixel: u16,
}

#[derive(Debug)]
pub struct GlyphRender {
	pub u: u32,
	pub v: u32,
	pub w: u32,
	pub h: u32,
}

pub struct SculpterRaster<'font> {
	opts: SculpterOptions,
	faces: Vec<SculpterRasterFace<'font>>,
	atlas: AtlasImage<image::Luma<u8>>,
	allocator: BucketedAtlasAllocator,
	allocations: HashMap<GlyphKey, Option<Allocation>>,
	write_queue: Vec<GlyphKey>,
}

impl<'font> SculpterRaster<'font> {
	pub fn new(stack: &'font SculpterFontStack<'font>, opts: &SculpterOptions) -> Self {
		let mut faces = Vec::new();
		for entry in stack.entries() {
			let location = &entry.location;
			let outlines = entry.font.outline_glyphs();
			let pixels_per_em = entry.units_per_em * PT_PER_PX;
			#[cfg(debug_assertions)]
			let charmap = entry.font.charmap();

			faces.push(SculpterRasterFace {
				location: location.into(),
				outlines,
				pixels_per_em,
				#[cfg(debug_assertions)]
				charmap,
			})
		}

		Self {
			opts: opts.clone(),
			faces,
			atlas: AtlasImage::empty(),
			allocator: BucketedAtlasAllocator::new(size2(0, 0)),
			allocations: HashMap::new(),
			write_queue: Vec::new(),
		}
	}
}

impl SculpterRaster<'_> {
	pub fn add_glyph(
		&mut self,
		face_ref: ShapeFaceRef,
		glyph_id: GlyphId16,
		font_size: I10F6,
		pos_x: I26F6,
	) -> GlyphKey {
		let sub_pixel = pos_x & self.opts.raster_sub_pixel_mask;
		let sub_pixel = if sub_pixel != self.opts.raster_sub_pixel_mask {
			sub_pixel.to_num()
		} else {
			0
		};
		let key = GlyphKey {
			face_ref,
			glyph_id: glyph_id.to_u16(),
			font_size,
			sub_pixel,
		};
		if let hash_map::Entry::Vacant(e) = self.allocations.entry(key) {
			e.insert(None);
			self.write_queue.push(key);
		}
		key
	}

	pub fn get_glyph_render(&self, key: &GlyphKey) -> Option<GlyphRender> {
		let alloc = self.allocations.get(key)?.as_ref()?;
		let u = alloc.rectangle.min.x as u32;
		let v = alloc.rectangle.min.y as u32;
		let w = (alloc.rectangle.width() - ATLAS_MARGIN) as u32;
		let h = (alloc.rectangle.height() - ATLAS_MARGIN) as u32;
		Some(GlyphRender { u, v, w, h })
	}

	pub fn with_atlas<T, F: FnOnce(&AtlasImage) -> T>(
		&mut self,
		inner: F,
	) -> Result<T, SculpterRasterWriteAtlasErrors> {
		self.update_atlas()?;
		Ok(inner(&self.atlas))
	}

	fn update_atlas(&mut self) -> Result<(), SculpterRasterWriteAtlasErrors> {
		if self.write_queue.is_empty() {
			return Ok(());
		}
		#[cfg(debug_assertions)]
		if log::log_enabled!(log::Level::Debug) {
			self.log_atlas_stats(log::Level::Debug);
		}

		let mut outline_buf = Vec::new();
		let mut builder_reuse = None;
		for key in self.write_queue.drain(..) {
			let face_ref = key.face_ref;
			let font_size = key.font_size;
			let glyph_id = key.glyph_id;
			let sub_pixel: f32 = U10F6::from_bits(key.sub_pixel).to_num();

			let font = &self.faces[face_ref.0 as usize];
			let Some(outline) = font.outlines.get(glyph_id.into()) else {
				continue;
			};

			outline_buf.clear();
			outline_buf.resize(outline.draw_memory_size(skrifa::outline::Hinting::None), 0);
			let settings = DrawSettings::unhinted(Size::new(font_size.to_num()), font.location)
				.with_memory(Some(&mut outline_buf));

			let mut builder = builder_reuse.take().unwrap_or_default();
			outline.draw(settings, &mut PathPen(&mut builder))?;
			let Some(path) = builder.finish() else {
				continue;
			};

			let bounds = path.bounds();
			let size = etagere::size2(
				bounds.width().ceil() as i32 + ATLAS_MARGIN,
				bounds.height().ceil() as i32 + ATLAS_MARGIN,
			);
			let alloc = if let Some(alloc) = self.allocator.allocate(size) {
				alloc
			} else {
				let max = size2(
					self.opts.max_glyph_texture_size as i32,
					self.opts.max_glyph_texture_size as i32,
				);
				let incr = size2(ATLAS_GROWTH_SIZE as i32, ATLAS_GROWTH_SIZE as i32);
				self.allocator.grow((self.allocator.size() + incr).min(max));
				let alloc = self
					.allocator
					.allocate(size)
					.ok_or(SculpterRasterWriteAtlasErrors::AtlasAllocatorGrow)?;
				let alloc_size = self.allocator.size();
				self.atlas
					.grow(alloc_size.width as u32, alloc_size.height as u32)?;
				alloc
			};
			self.allocations.insert(key, Some(alloc));

			self.atlas.with_mask(|mask| {
				mask.fill_path(
					&path,
					tiny_skia::FillRule::Winding,
					true,
					Transform::from_translate(
						(alloc.rectangle.min.x - ATLAS_MARGIN) as f32 - bounds.left() + sub_pixel,
						(alloc.rectangle.max.y - ATLAS_MARGIN) as f32 - bounds.bottom(),
					),
				);
			})?;
			builder_reuse = Some(path.clear());
		}
		self.atlas.bump_version();

		Ok(())
	}

	#[cfg(debug_assertions)]
	fn log_atlas_stats(&self, level: log::Level) {
		let mut cnt = 0;
		let mut repeat = BTreeMap::new();
		let mut size_repeat = BTreeMap::new();
		for k in self.allocations.keys() {
			cnt += 1;
			let e: &mut usize = repeat.entry((k.face_ref, k.glyph_id)).or_default();
			*e += 1;
			let e: &mut usize = size_repeat
				.entry((k.face_ref, k.glyph_id, k.font_size))
				.or_default();
			*e += 1;
		}

		let atlas_size = self.allocator.size();
		let atlas_avail = I26F6::from_num(atlas_size.width * atlas_size.height);
		let atlas_used = I26F6::from_num(self.allocator.allocated_space());
		let atlas_perc = atlas_used.checked_div(atlas_avail).unwrap_or_default();
		log::log!(level, "Atlas entries: {}", cnt);
		log::log!(
			level,
			"Atlas size {}x{}, {} used",
			atlas_size.width,
			atlas_size.height,
			atlas_perc
		);

		let mut face_rev_glyph = BTreeMap::new();
		let repeat = {
			let mut v = repeat.into_iter().collect::<Vec<_>>();
			v.sort_by_key(|(_, n)| *n);
			v
		};
		log::log!(level, "Glyphs repeated {}:", repeat.len());
		for (i, ((face_ref, glyph_id), n)) in repeat.into_iter().rev().take(10).enumerate() {
			let i = i + 1;
			let rev_glyph = face_rev_glyph.entry(face_ref).or_insert_with(|| {
				let charmap = &self.faces[face_ref.0 as usize].charmap;
				charmap
					.mappings()
					.map(|(c, gid)| (gid, c))
					.collect::<BTreeMap<_, _>>()
			});
			let c = rev_glyph
				.get(&glyph_id.into())
				.and_then(|c| char::from_u32(*c))
				.unwrap_or('□');
			log::log!(level, "{i}. f{} g{:04} '{}' {}", face_ref.0, glyph_id, c, n);
		}

		let size_repeat = {
			let mut v = size_repeat.into_iter().collect::<Vec<_>>();
			v.sort_by_key(|(_, n)| *n);
			v
		};
		log::log!(level, "Glyphs size repeated {}:", size_repeat.len());
		for (i, ((face_ref, glyph_id, font_size), n)) in
			size_repeat.into_iter().rev().take(10).enumerate()
		{
			let i = i + 1;
			let rev_glyph = face_rev_glyph.entry(face_ref).or_insert_with(|| {
				let charmap = &self.faces[face_ref.0 as usize].charmap;
				charmap
					.mappings()
					.map(|(c, gid)| (gid, c))
					.collect::<BTreeMap<_, _>>()
			});
			let c = rev_glyph
				.get(&glyph_id.into())
				.and_then(|c| char::from_u32(*c))
				.unwrap_or('□');
			log::log!(
				level,
				"{i}. f{} g{:04} s{} '{}' {}",
				face_ref.0,
				glyph_id,
				font_size,
				c,
				n
			);
		}
	}
}

struct PathPen<'a>(&'a mut tiny_skia::PathBuilder);

impl OutlinePen for PathPen<'_> {
	fn move_to(&mut self, x: f32, y: f32) {
		self.0.move_to(x, -y);
	}

	fn line_to(&mut self, x: f32, y: f32) {
		self.0.line_to(x, -y);
	}

	fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
		self.0.quad_to(cx0, -cy0, x, -y)
	}

	fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
		self.0.cubic_to(cx0, -cy0, cx1, -cy1, x, -y);
	}

	fn close(&mut self) {
		self.0.close();
	}
}
