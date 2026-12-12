use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use softbuffer::Buffer;
use softbuffer::Context;
use softbuffer::Surface;
use winit::application::ApplicationHandler;
use winit::event::KeyEvent;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::event_loop::ControlFlow;
use winit::event_loop::OwnedDisplayHandle;
use winit::keyboard::Key;
use winit::keyboard::NamedKey;
use winit::window::Window;
use winit::window::WindowId;

pub(crate) struct FpsCalculator {
	last_frame: Instant,
	window_ms: u64,
}

impl FpsCalculator {
	const DIVIDER_2: u64 = 3;

	pub(crate) fn new() -> Self {
		Self {
			last_frame: Instant::now(),
			window_ms: 0,
		}
	}

	pub(crate) fn tick(&mut self) {
		let instant = Instant::now();
		let frame = instant.duration_since(self.last_frame).as_millis() as u64;
		let avg = self.window_ms >> Self::DIVIDER_2;
		self.window_ms = self.window_ms + frame - avg;
		self.last_frame = instant;
	}

	pub(crate) fn fps(&self) -> u64 {
		(1000_u64 << Self::DIVIDER_2)
			.checked_div(self.window_ms)
			.unwrap_or(0)
	}
}

pub(crate) trait Renderer {
	fn render_frame<'buffer>(
		&mut self,
		elapsed: Duration,
		buffer: &mut Buffer<'buffer, OwnedDisplayHandle, Rc<Window>>,
	);

	fn stats_tick(&self) {}
}

// Aim for about 60fps
const TICK: Duration = Duration::from_millis(16);

const STAT_TICK: Duration = Duration::from_secs(5);

struct SurfaceState {
	window: Rc<Window>,
	surface: Surface<OwnedDisplayHandle, Rc<Window>>,
}

pub(crate) struct App<R> {
	start: Instant,
	stat_time: Instant,
	fps: FpsCalculator,
	context: Context<OwnedDisplayHandle>,
	surface_state: Option<SurfaceState>,
	renderer: R,
}

impl<R: Renderer> App<R> {
	pub(crate) fn new(context: Context<OwnedDisplayHandle>, renderer: R) -> Self {
		Self {
			start: Instant::now(),
			stat_time: Instant::now(),
			fps: FpsCalculator::new(),
			context,
			surface_state: None,
			renderer,
		}
	}
}

impl<R: Renderer> ApplicationHandler for App<R> {
	fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
		log::info!("resumed");
		let window = event_loop
			.create_window(Window::default_attributes())
			.unwrap();
		window.set_title("Rasteri Render");
		let window = Rc::new(window);

		let size = window.inner_size();

		let mut surface = Surface::new(&self.context, window.clone()).unwrap();
		if let (Some(width), Some(height)) =
			(NonZeroU32::new(size.width), NonZeroU32::new(size.height))
		{
			surface.resize(width, height).unwrap();
		}

		self.surface_state = Some(SurfaceState { window, surface });
	}

	fn suspended(&mut self, _event_loop: &winit::event_loop::ActiveEventLoop) {
		log::info!("suspended");
		self.surface_state.take();
	}

	fn new_events(
		&mut self,
		event_loop: &winit::event_loop::ActiveEventLoop,
		cause: winit::event::StartCause,
	) {
		match cause {
			winit::event::StartCause::Init => {
				let next_tick = Instant::now() + TICK;
				event_loop.set_control_flow(ControlFlow::WaitUntil(next_tick));
			}
			winit::event::StartCause::ResumeTimeReached { .. } => {
				if let Some(ref surface_state) = self.surface_state {
					surface_state.window.request_redraw();
				}
				let now = Instant::now();
				if now.duration_since(self.stat_time) > STAT_TICK {
					println!("{} fps", self.fps.fps());
					self.renderer.stats_tick();
					self.stat_time = now;
				}
				let next_tick = now + TICK;
				event_loop.set_control_flow(ControlFlow::WaitUntil(next_tick));
			}
			_ => {}
		}
	}

	fn window_event(
		&mut self,
		event_loop: &ActiveEventLoop,
		window_id: WindowId,
		event: WindowEvent,
	) {
		let Some(SurfaceState { window, surface }) = self.surface_state.as_mut() else {
			log::debug!("No surface");
			return;
		};
		if window.id() != window_id {
			log::debug!("Different window event");
			return;
		}
		match event {
			WindowEvent::Resized(size) => {
				if let (Some(width), Some(height)) =
					(NonZeroU32::new(size.width), NonZeroU32::new(size.height))
				{
					surface.resize(width, height).unwrap();
				}
			}
			WindowEvent::RedrawRequested => {
				self.fps.tick();
				let elapsed = self.start.elapsed();
				let mut buffer = surface.buffer_mut().unwrap();
				self.renderer.render_frame(elapsed, &mut buffer);
				buffer.present().unwrap();
			}
			WindowEvent::CloseRequested
			| WindowEvent::KeyboardInput {
				event: KeyEvent {
					logical_key: Key::Named(NamedKey::Escape),
					..
				},
				..
			} => event_loop.exit(),
			_ => {}
		}
	}
}
