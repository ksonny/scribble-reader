use std::fmt::Display;
use std::hash::Hash;
use std::hash::Hasher;
use std::ops::Range;

use fixed::types::I26F6;

pub use crate::atlas::AtlasImage;
pub use crate::fonts::SculpterFontErrors;
pub use crate::fonts::SculpterFontStack;
pub use crate::fonts::SculpterFontStackError;
pub use crate::fonts::SculpterFonts;
pub use crate::fonts::SculpterFontsBuilder;
use crate::lines::StyledGlyphs;
use crate::lines::StyledLines;
use crate::printer::GlyphKey;
use crate::printer::GlyphMapEntry;
use crate::printer::SculpterPrinter;
use crate::shaper::GlyphPlan;
use crate::shaper::SculptureShaper;
pub use crate::shaper::ShapeFaceRef;

mod atlas;
mod fonts;
mod lines;
pub mod printer;
pub mod raster;
mod shaper;

pub type Fixed = I26F6;

const PX_PER_PT: I26F6 = I26F6::lit("96").strict_div(I26F6::lit("72"));
const PT_PER_PX: I26F6 = I26F6::lit("72").strict_div(I26F6::lit("96"));

#[derive(Debug, Default, Hash)]
pub enum Family<'a> {
	Name(&'a str),
	#[default]
	Serif,
	SansSerif,
}

impl Display for Family<'_> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Family::Name(family) => write!(f, "{}", family),
			Family::Serif => write!(f, "serif"),
			Family::SansSerif => write!(f, "sans-serif"),
		}
	}
}

#[derive(Debug, Clone, Copy, Hash)]
pub enum Axis {
	Wght,
	Wdth,
	Ital,
	Slnt,
	Opzs,
}

impl Axis {
	fn as_bytes(&self) -> &'static [u8; 4] {
		match self {
			Axis::Wght => b"wght",
			Axis::Wdth => b"wdth",
			Axis::Ital => b"ital",
			Axis::Slnt => b"slnt",
			Axis::Opzs => b"opzs",
		}
	}
}

impl Display for Axis {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Axis::Wght => write!(f, "wght"),
			Axis::Wdth => write!(f, "wdth"),
			Axis::Ital => write!(f, "ital"),
			Axis::Slnt => write!(f, "slnt"),
			Axis::Opzs => write!(f, "opzs"),
		}
	}
}

#[derive(Debug, Hash)]
pub struct Variation {
	pub axis: Axis,
	pub value: Fixed,
}

impl Variation {
	pub fn new(axis: Axis, value: Fixed) -> Self {
		Self { axis, value }
	}
}

#[derive(Debug)]
pub struct FontOptions<'a> {
	family: Family<'a>,
	variations: Vec<Variation>,
}

impl<'a> FontOptions<'a> {
	pub fn new(family: Family<'a>, variations: Vec<Variation>) -> Self {
		Self { family, variations }
	}
}

impl Hash for FontOptions<'_> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.family.hash(state);
		for v in &self.variations {
			v.axis.hash(state);
			v.value.hash(state);
		}
	}
}

impl Display for FontOptions<'_> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "[{}", self.family)?;
		if !self.variations.is_empty() {
			write!(f, " v:")?;
			let mut iter = self.variations.iter().peekable();
			while let Some(v) = iter.next() {
				write!(f, "{}={}", v.axis, v.value)?;
				if iter.peek().is_some() {
					write!(f, ",")?;
				}
			}
		}
		write!(f, "]")?;
		Ok(())
	}
}

#[derive(Debug)]
pub struct FontStyle {
	pub face_ref: ShapeFaceRef,
	pub font_size: Fixed,
	pub line_height_em: Fixed,
}

#[derive(Debug, Clone)]
pub struct SculpterOptions {
	/// Optimize atlas usage by masking out sub pixel bits
	///
	/// Only fraction bits are used.
	pub raster_sub_pixel_mask: I26F6,
	/// Upper bound for glyph atlas texture
	///
	/// Needs to be at least 512, which is the initial atlas size
	pub max_glyph_texture_size: u32,
}

impl Default for SculpterOptions {
	fn default() -> Self {
		Self {
			raster_sub_pixel_mask: I26F6::from_bits(!0b1),
			max_glyph_texture_size: 8192,
		}
	}
}

pub fn create_sculpter<'sculpter, 'font>(
	font_stack: &'sculpter SculpterFontStack<'font>,
	options: SculpterOptions,
) -> Sculpter<'sculpter> {
	let shaper = SculptureShaper::new(font_stack);
	let mut printer = SculpterPrinter::new([options.max_glyph_texture_size; 2]);
	for entry in font_stack.entries() {
		printer.add(entry.printer_font.clone());
	}

	Sculpter {
		shaper,
		printer,
		glyphs: Vec::new(),
		styles: Vec::new(),
		options,
	}
}

#[derive(Debug)]
pub struct SculpterInput<'a> {
	pub style: FontStyle,
	pub input: &'a str,
}

#[derive(Debug, Clone)]
pub struct SculpterHandle {
	glyphs_start: usize,
	glyphs_end: usize,
}

impl SculpterHandle {
	pub fn is_empty(&self) -> bool {
		self.glyph_range().is_empty()
	}

	pub fn glyph_range(&self) -> Range<usize> {
		self.glyphs_start..self.glyphs_end
	}
}

#[derive(Debug)]
struct Style {
	face_ref: ShapeFaceRef,
	font_size: I26F6,
	line_height_em: I26F6,
	end_index: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SculpterShapeError {
	#[error("Face not found")]
	FaceNotFound,
}

pub struct Sculpter<'font> {
	shaper: SculptureShaper<'font>,
	printer: SculpterPrinter<'font>,
	glyphs: Vec<GlyphPlan>,
	styles: Vec<Style>,
	options: SculpterOptions,
}

impl Sculpter<'_> {
	pub fn shape<'input>(
		&mut self,
		inputs: impl ExactSizeIterator<Item = SculpterInput<'input>>,
	) -> Result<SculpterHandle, SculpterShapeError> {
		let len = inputs.len();
		let glyphs_start = self.glyphs.len();
		for (i, SculpterInput { style, input }) in inputs.enumerate() {
			let input = if i == 0 {
				input.trim_start()
			} else if i + 1 == len {
				input.trim_end()
			} else {
				input
			};
			if input.is_empty() {
				continue;
			}

			let face_ref = style.face_ref;
			let font_size = style.font_size;
			let line_height_em = style.line_height_em;

			self.shaper.shape(face_ref, input, &mut self.glyphs)?;

			self.styles.push(Style {
				face_ref,
				font_size,
				line_height_em,
				end_index: self.glyphs.len(),
			});
		}
		let glyphs_end = self.glyphs.len();

		Ok(SculpterHandle {
			glyphs_start,
			glyphs_end,
		})
	}
}

#[derive(Debug)]
pub struct MeasureResult {
	pub height: I26F6,
	pub lines: u32,
}

impl Sculpter<'_> {
	pub fn measure(
		&self,
		handle: &SculpterHandle,
		width_px: u32,
		empty_line_height_px: I26F6,
	) -> MeasureResult {
		let empty_line_height = empty_line_height_px.round();

		let mut measure_height = I26F6::ZERO;
		let mut lines = 0;
		let lines_iter = StyledLines::new(
			handle.glyphs_start,
			&self.styles,
			&self.glyphs[handle.glyph_range()],
			I26F6::from_num(width_px) * PT_PER_PX,
		);
		for line in lines_iter {
			if line.glyphs.is_empty() {
				measure_height += empty_line_height;
				continue;
			}

			let line_style = line
				.height_decider_style()
				.expect("Should never happen, no style for line with glyphs");

			let font_height = line_style.font_size * PX_PER_PT;
			measure_height += font_height;

			let line_space = font_height * (line_style.line_height_em - I26F6::ONE);
			// Round to nearest pixel
			measure_height = (measure_height + line_space).round();
			lines += 1;
		}

		MeasureResult {
			height: measure_height,
			lines,
		}
	}
}

#[derive(Debug)]
pub struct DisplayGlyph {
	pub pos: [f32; 2],
	pub dim: [f32; 2],
	pub uv_pos: [u32; 2],
	pub uv_dim: [u32; 2],
}

#[derive(Debug)]
pub struct TextBlock {
	pub block_height: I26F6,
	pub glyphs: Vec<DisplayGlyph>,
}

#[derive(Debug, thiserror::Error)]
pub enum SculpterPrinterError {
	#[error("Failed to grow atlas")]
	GrowAtlasFailed,
	#[error("atlas grow error: {0}")]
	AtlasGrow(#[from] atlas::AtlasGrowError),
	#[error("atlas crop error: {0}")]
	AtlasCrop(#[from] atlas::AtlasCropError),
}

impl Sculpter<'_> {
	pub fn render_block(
		&mut self,
		handle: &mut SculpterHandle,
		width_px: u32,
		height_px: u32,
		empty_line_height_px: I26F6,
	) -> Result<TextBlock, SculpterPrinterError> {
		let empty_line_height = empty_line_height_px.round();

		let mut output = Vec::new();
		let mut block_height = I26F6::ZERO;
		let lines_iter = StyledLines::new(
			handle.glyphs_start,
			&self.styles,
			&self.glyphs[handle.glyph_range()],
			I26F6::from_num(width_px) * PT_PER_PX,
		);
		for line in lines_iter {
			if block_height + empty_line_height > height_px {
				break;
			}
			if line.glyphs.is_empty() {
				log::info!("empty line, end {}", line.end());
				handle.glyphs_start = line.end();
				block_height += empty_line_height;
				continue;
			}

			let line_style = line
				.clone()
				.height_decider_style()
				.expect("Should never happen, no style for line with glyphs");

			let font_height = line_style.font_size * PX_PER_PT;
			if block_height + font_height > height_px {
				break;
			}
			block_height += font_height;

			let x_origin = I26F6::ZERO;
			let y_origin = block_height;

			handle.glyphs_start = line.end();
			print_line(
				&mut self.printer,
				x_origin,
				y_origin,
				line,
				&mut output,
				&self.options,
			)?;

			let line_space = font_height * (line_style.line_height_em - I26F6::ONE);
			if block_height + line_space > height_px {
				break;
			}
			// Round to nearest pixel
			block_height = (block_height + line_space).round();
		}

		Ok(TextBlock {
			block_height,
			glyphs: output,
		})
	}
}

fn print_line(
	printer: &mut SculpterPrinter,
	x_origin: I26F6,
	y_origin: I26F6,
	styled_glyphs: StyledGlyphs<'_>,
	glyphs: &mut Vec<DisplayGlyph>,
	options: &SculpterOptions,
) -> Result<(), SculpterPrinterError> {
	let hyphen_style = styled_glyphs.hyphen_style();

	let mut x_pos = x_origin;
	for (style, glyph) in styled_glyphs {
		if matches!(glyph.br, crate::shaper::BreakpointType::Newline) {
			// Ignore newline characters included in print
			continue;
		}

		let x_advance = glyph.pos.x_advance * style.font_size * PX_PER_PT;
		let x_offset = glyph.pos.x_offset * style.font_size * PX_PER_PT;
		let y_offset = glyph.pos.y_offset * style.font_size * PX_PER_PT;

		let font_size = style.font_size * PX_PER_PT;
		let sub_pixel = (x_pos + x_offset).frac();
		let key = GlyphKey::from_glyph(glyph, font_size, sub_pixel, options);
		let entry = if let Some(entry) = printer.get_entry(&key) {
			entry
		} else {
			printer.alloc_glyph(key)?
		};

		if let Some(GlyphMapEntry { alloc, outline }) = entry {
			let bounds = outline.px_bounds();

			let x = x_pos + x_offset - sub_pixel + I26F6::from_num(bounds.min.x);
			let y = y_origin + y_offset + I26F6::from_num(bounds.min.y);
			let w = bounds.width();
			let h = bounds.height();

			let u = alloc.rectangle.min.x;
			let v = alloc.rectangle.min.y;
			let uv_w = bounds.width();
			let uv_h = bounds.height();

			glyphs.push(DisplayGlyph {
				pos: [x.to_num(), y.to_num()],
				dim: [w, h],
				uv_pos: [u as u32, v as u32],
				uv_dim: [uv_w as u32, uv_h as u32],
			});
		}
		x_pos += x_advance;
	}
	if let Some(style) = hyphen_style {
		let face_ref = style.face_ref;
		let glyph_id = printer.fonts[face_ref.0 as usize].hyphen_glyph_id;
		let font_size = style.font_size * PX_PER_PT;
		let key = GlyphKey::new(face_ref, glyph_id, font_size, I26F6::ZERO);
		let entry = if let Some(entry) = printer.get_entry(&key) {
			entry
		} else {
			printer.alloc_glyph(key)?
		};

		if let Some(GlyphMapEntry { alloc, outline }) = entry {
			let bounds = outline.px_bounds();

			let x = x_pos + I26F6::from_num(bounds.min.x);
			let y = y_origin + I26F6::from_num(bounds.min.y);
			let w = bounds.width();
			let h = bounds.height();

			let u = alloc.rectangle.min.x;
			let v = alloc.rectangle.min.y;
			let uv_w = bounds.width();
			let uv_h = bounds.height();

			glyphs.push(DisplayGlyph {
				pos: [x.to_num(), y.to_num()],
				dim: [w, h],
				uv_pos: [u as u32, v as u32],
				uv_dim: [uv_w as u32, uv_h as u32],
			});
		}
	}
	Ok(())
}

impl Sculpter<'_> {
	pub fn clear_glyphs(self) -> Self {
		let Self {
			shaper,
			printer,
			mut glyphs,
			mut styles,
			options,
		} = self;

		glyphs.clear();
		styles.clear();

		Self {
			shaper,
			printer,
			glyphs,
			styles,
			options,
		}
	}

	pub fn write_glyph_atlas(
		&mut self,
		atlas: &mut AtlasImage,
	) -> Result<(), SculpterPrinterError> {
		self.printer.write_glyph_atlas(atlas)
	}
}
