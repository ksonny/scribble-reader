mod common;

use std::rc::Rc;
use std::time::Duration;

use fixed::types::I10F6;
use fixed::types::I26F6;
use sculpter::FontOptions;
use sculpter::SculpterFontStack;
use sculpter::SculpterFontsBuilder;
use sculpter::raster::GlyphKey;
use sculpter::raster::SculpterRaster;
use skrifa::MetadataProvider;
use softbuffer::Buffer;
use softbuffer::Context;
use winit::event_loop::EventLoop;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

use crate::common::App;
use crate::common::Renderer;

const LITERATA_VF_TTF: &[u8] = include_bytes!(concat!(
	env!("CARGO_MANIFEST_DIR"),
	"/../main/resources/Literata-VariableFont_opsz,wght.ttf"
));

#[derive(Debug, thiserror::Error)]
enum Errors {
	#[error(transparent)]
	EventLoop(#[from] winit::error::EventLoopError),
	#[error(transparent)]
	SoftBuffer(#[from] softbuffer::SoftBufferError),
	#[error(transparent)]
	SculpterFont(#[from] sculpter::SculpterFontErrors),
	#[error(transparent)]
	SculpterFontStack(#[from] sculpter::SculpterFontStackError),
}

fn main() -> Result<(), Errors> {
	env_logger::builder()
		.filter_level(log::LevelFilter::Info)
		.parse_default_env()
		.init();

	let fonts = SculpterFontsBuilder::new("Literata", "Open Sans")
		.add_font(LITERATA_VF_TTF, 0)?
		.build();
	let mut stack = SculpterFontStack::new(&fonts);
	let font_opts = FontOptions::new(
		sculpter::Family::Serif,
		vec![sculpter::Variation {
			axis: sculpter::Axis::Wght,
			value: sculpter::Fixed::lit("400.0"),
		}],
	);
	let face_ref = stack.add(&font_opts)?;

	let charmap = fonts
		.find_font(&font_opts)
		.and_then(|f| f.font().ok())
		.expect("Missing font")
		.charmap();
	let font_size = I10F6::from_num(48);
	let glyph_ids = [
		charmap.map('A').unwrap(),
		charmap.map('R').unwrap(),
		charmap.map('g').unwrap(),
		charmap.map('h').unwrap(),
		charmap.map('!').unwrap(),
	];

	let mut raster = SculpterRaster::new(&stack, &sculpter::SculpterOptions::default());
	let glyphs = glyph_ids
		.iter()
		.cloned()
		.map(|id| raster.add_glyph(face_ref, id.try_into().unwrap(), font_size, I26F6::ZERO))
		.collect::<Vec<_>>();

	let event_loop = EventLoop::new()?;
	let context = Context::new(event_loop.owned_display_handle())?;
	let mut app = App::new(context, GlyphRenderer { raster, glyphs });
	event_loop.run_app(&mut app)?;

	Ok(())
}

struct GlyphRenderer<'font> {
	raster: SculpterRaster<'font>,
	glyphs: Vec<GlyphKey>,
}

impl Renderer for GlyphRenderer<'_> {
	fn render_frame<'buffer>(
		&mut self,
		_elapsed: Duration,
		buffer: &mut Buffer<'buffer, OwnedDisplayHandle, Rc<Window>>,
	) {
		let (mw, mh) = (buffer.width(), buffer.height());
		let gs = self
			.glyphs
			.iter()
			.filter_map(|key| self.raster.get_glyph_render(key))
			.collect::<Vec<_>>();

		self.raster
			.with_atlas(|atlas| {
				let raw = atlas.as_raw();
				let aw = atlas.width();
				let mut x0 = 0;
				let y0 = 0;
				for g in gs {
					let u0 = g.u;
					let v0 = g.v;
					for y in 0..g.h {
						if y0 + y >= mh.get() {
							continue;
						}
						for x in 0..g.w {
							if x0 + x >= mw.get() {
								continue;
							}
							let atlas_idx = (v0 + y) * aw + u0 + x;
							let buffer_idx = (y0 + y) * mw.get() + x0 + x;

							let alpha = raw[atlas_idx as usize] as u32;
							let color = alpha | (alpha << 8) | (alpha << 16);
							buffer[buffer_idx as usize] = color;
						}
					}
					x0 += g.w + 2;
				}
			})
			.inspect_err(|e| log::info!("with atlas err: {e}"))
			.unwrap();
	}
}

#[allow(unused)]
struct ZeroRenderer;

impl Renderer for ZeroRenderer {
	fn render_frame<'buffer>(
		&mut self,
		_elapsed: Duration,
		buffer: &mut Buffer<'buffer, OwnedDisplayHandle, Rc<Window>>,
	) {
		let (width, height) = (buffer.width(), buffer.height());
		for y in 0..height.get() {
			for x in 0..width.get() {
				let idx = y * width.get() + x;
				buffer[idx as usize] = 0;
			}
		}
	}
}
