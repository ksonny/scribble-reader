#![allow(dead_code)]
use std::array;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::io;
use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;
use egui::Align;
use egui::CentralPanel;
use egui::Color32;
use egui::CornerRadius;
use egui::Layout;
use egui::Panel;
use egui::ProgressBar;
use egui::RichText;
use egui::Vec2;
use image::ImageReader;
use lucide_icons::Icon;
use pixelator::PixelatorAssistant;
use pixelator::PixelatorPatchError;
use pixelator::PixelatorTextures;
use pixelator::PixmapData;
use pixelator::PixmapDimensions;
use pixelator::PixmapRef;
use scribe::Book;
use scribe::BookId;
use scribe::LibraryScribeAssistant;
use scribe::RecordKeeper;
use scribe::RecordKeeperAssistant;
use scribe::RecordKeeperError;
use serde::Deserialize;
use serde::Serialize;

use crate::AppBell;
use crate::AppEvent;
use crate::gestures::Direction;
use crate::gestures::Gesture;
use crate::renderer::Painter;
use crate::ui::MainMenuBar;
use crate::ui::MenuItem;
use crate::ui::OnAction;
use crate::ui::UiIcon;
use crate::ui::theme;
use crate::views::EventResult;
use crate::views::GestureResult;
use crate::views::ViewHandle;

pub const LIBRARY_LIST_SIZE: usize = 5;

struct BookCard {
	id: BookId,
	title: Option<Arc<String>>,
	author: Option<Arc<String>>,
	percent_read: u32,
	sort_by: SortBy,
	opened_at: Option<DateTime<Utc>>,
	modified_at: DateTime<Utc>,
	added_at: DateTime<Utc>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum SortBy {
	#[default]
	Modified,
	Added,
	Opened,
	Title,
}

impl SortBy {
	fn as_str(&self) -> &str {
		match self {
			SortBy::Modified => "Modified order",
			SortBy::Added => "Added order",
			SortBy::Opened => "Opened order",
			SortBy::Title => "Title order",
		}
	}
}

#[derive(Debug)]
struct Sortable {
	modified_at: i64,
	added_at: i64,
	opened_at: Option<i64>,
	title: Option<Arc<String>>,
}

impl Sortable {
	fn new(book: &Book) -> Self {
		Self {
			modified_at: book.modified_at.timestamp(),
			added_at: book.added_at.timestamp(),
			opened_at: book.opened_at.as_ref().map(DateTime::timestamp),
			title: book.title.clone(),
		}
	}
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
struct ViewState {
	sort_by: SortBy,
	page: u32,
}

#[derive(Default, Clone)]
struct PixmapRect {
	xmin: u32,
	ymin: u32,
	xmax: u32,
	ymax: u32,
}

impl PixmapRect {
	fn width(&self) -> u32 {
		self.xmax - self.xmin
	}

	fn height(&self) -> u32 {
		self.ymax - self.ymin
	}
}

#[derive(Debug, thiserror::Error)]
enum ThumbnailAtlasError {
	#[error(transparent)]
	PixelatorPatch(#[from] PixelatorPatchError),
}

#[derive(Default, Debug)]
enum CacheKeep {
	#[default]
	No,
	Keep,
}

struct ThumbnailEntry {
	key: Option<BookId>,
	keep: CacheKeep,
	rect: PixmapRect,
	used: PixmapDimensions,
}

const THUMBNAIL_WIDTH: u32 = 320;
const THUMBNAIL_HEIGHT: u32 = 320;
const TEXTURE_SIZE: u32 = 2048;
const V_LEN: u32 = TEXTURE_SIZE / THUMBNAIL_WIDTH;
const H_LEN: u32 = TEXTURE_SIZE / THUMBNAIL_HEIGHT;
const ENTRIES: u32 = V_LEN * H_LEN;

struct ThumbnailAtlas {
	pixmap: PixmapRef,
	write_ptr: u32,
	texture_id: Option<egui::TextureId>,
	entries: [ThumbnailEntry; ENTRIES as usize],
}

impl ThumbnailAtlas {
	fn new(pixelator: &PixelatorAssistant) -> Self {
		let pixmap = pixelator.create_empty(
			[TEXTURE_SIZE, TEXTURE_SIZE].into(),
			pixelator::PixmapFormat::RgbA,
		);

		let entries = array::from_fn(|i| {
			let (x, y) = (i as u32 % V_LEN, i as u32 / H_LEN);

			let xmin = x * THUMBNAIL_WIDTH;
			let ymin = y * THUMBNAIL_HEIGHT;
			let xmax = xmin + THUMBNAIL_WIDTH;
			let ymax = ymin + THUMBNAIL_HEIGHT;
			debug_assert!(xmax <= TEXTURE_SIZE);
			debug_assert!(ymax <= TEXTURE_SIZE);

			ThumbnailEntry {
				key: None,
				keep: CacheKeep::No,
				used: [0, 0].into(),
				rect: PixmapRect {
					xmin,
					ymin,
					xmax,
					ymax,
				},
			}
		});

		Self {
			pixmap,
			write_ptr: 0,
			texture_id: None,
			entries,
		}
	}

	fn contains(&mut self, key: &BookId) -> bool {
		self.entries
			.iter()
			.any(|e| e.key.is_some_and(|k| k == *key))
	}

	fn get(&mut self, key: &BookId) -> Option<PixmapRect> {
		let entry = self
			.entries
			.iter_mut()
			.find(|e| e.key.is_some_and(|k| k == *key))?;
		entry.keep = CacheKeep::Keep;

		Some(PixmapRect {
			xmin: entry.rect.xmin,
			ymin: entry.rect.ymin,
			xmax: entry.rect.xmin + entry.used.width(),
			ymax: entry.rect.ymin + entry.used.height(),
		})
	}

	fn remove(&mut self, key: &BookId) {
		let Some(entry) = self
			.entries
			.iter_mut()
			.find(|e| e.key.is_some_and(|k| k == *key))
		else {
			return;
		};
		entry.key = None;
	}

	fn insert(
		&mut self,
		pixelator: &PixelatorAssistant,
		id: BookId,
		image: image::RgbaImage,
	) -> Result<(), ThumbnailAtlasError> {
		let mut ptr = self.write_ptr as usize;
		let len = self.entries.len();
		for _ in 0..(2 * len) {
			ptr = (ptr + 1) % len;
			let entry = &mut self.entries[ptr];
			if entry.key.is_some() && matches!(entry.keep, CacheKeep::Keep) {
				entry.keep = CacheKeep::No;
			} else {
				if image.width() > THUMBNAIL_WIDTH || image.height() > THUMBNAIL_HEIGHT {
					log::warn!("Threw away thumbnail for book {id} exceeding max size");
					return Ok(());
				}

				self.write_ptr = ptr as u32;
				entry.key = Some(id);
				entry.keep = CacheKeep::Keep;
				entry.used = [image.width(), image.height()].into();
				pixelator.patch(
					&self.pixmap,
					[entry.rect.xmin, entry.rect.ymin].into(),
					entry.used.clone(),
					PixmapData::RgbA(image.as_raw()),
				)?;
				return Ok(());
			}
		}
		unreachable!("Failed to put entry in after 2 laps")
	}
}

struct Shelves {
	books: BTreeMap<BookId, Book>,
	sorted: Vec<(BookId, Sortable)>,
	sort_by: SortBy,
	thumbnails: ThumbnailAtlas,
}

impl Shelves {
	fn open(
		pixelator: &PixelatorAssistant,
		books: BTreeMap<BookId, Book>,
		sort_by: SortBy,
	) -> Self {
		log::info!("Open library with {} books", books.len());
		let thumbnails = ThumbnailAtlas::new(pixelator);
		let sorted = books
			.iter()
			.map(|(id, b)| (*id, Sortable::new(b)))
			.collect();
		let mut shelves = Self {
			books,
			sort_by,
			sorted,
			thumbnails,
		};
		shelves.sort_books();
		shelves
	}

	fn update(&mut self, book: Book) {
		self.thumbnails.remove(&book.id);
		self.books.insert(book.id, book);
		self.sorted
			.splice(.., self.books.iter().map(|(id, b)| (*id, Sortable::new(b))));
		self.sort_books();
	}

	fn remove(&mut self, book_id: BookId) {
		self.thumbnails.remove(&book_id);
		self.books.remove(&book_id);
		self.sorted
			.splice(.., self.books.iter().map(|(id, b)| (*id, Sortable::new(b))));
		self.sort_books();
	}

	fn sort_books(&mut self) {
		match self.sort_by {
			SortBy::Modified => self.sorted.sort_by_key(|(_, k)| Reverse(k.modified_at)),
			SortBy::Added => self.sorted.sort_by_key(|(_, k)| Reverse(k.added_at)),
			SortBy::Opened => self.sorted.sort_by_key(|(_, k)| Reverse(k.opened_at)),
			SortBy::Title => self.sorted.sort_by_key(|(_, k)| k.title.clone()),
		}
	}

	fn book(&self, id: BookId) -> Option<&Book> {
		self.books.get(&id)
	}

	fn books(&self, n: std::ops::Range<u32>) -> Vec<BookId> {
		let start = n.start as usize;
		let end = (n.end as usize).min(self.sorted.len());

		self.sorted
			.get(start..end)
			.into_iter()
			.flatten()
			.map(|(id, _)| id)
			.cloned()
			.collect()
	}
}

pub(crate) struct LibraryView {
	bell: AppBell,
	records: RecordKeeperAssistant,
	scribe: LibraryScribeAssistant,
	pixelator: PixelatorAssistant,
	shelves: Shelves,
	state: ViewState,
	cards: [Option<BookCard>; LIBRARY_LIST_SIZE],
	statusline: Option<String>,
}

impl LibraryView {
	const STATE_KEY: &str = "library_view_state";

	pub(crate) fn create(
		bell: AppBell,
		records: RecordKeeper,
		scribe: LibraryScribeAssistant,
		pixelator: PixelatorAssistant,
	) -> Result<Self, RecordKeeperError> {
		let records = records.assistant()?;

		let state: ViewState = records
			.fetch_view_state(Self::STATE_KEY)?
			.unwrap_or_default();

		let books = match records.fetch_books() {
			Ok(books) => books,
			Err(e) => {
				log::error!("Fetch books error: {e}");
				BTreeMap::new()
			}
		};
		let mut shelves = Shelves::open(&pixelator, books, state.sort_by);
		let cards = read_cards(&mut shelves, &records, &pixelator, state.page);

		Ok(Self {
			bell,
			records,
			scribe,
			pixelator,
			shelves,
			state,
			cards,
			statusline: None,
		})
	}

	fn prev_page(&mut self) {
		self.state.page = self.state.page.saturating_sub(1);
		self.cards = read_cards(
			&mut self.shelves,
			&self.records,
			&self.pixelator,
			self.state.page,
		);
		let _ = self
			.records
			.record_view_state(Self::STATE_KEY, &self.state)
			.inspect_err(|e| log::warn!("Error saving state: {e}"));
	}

	fn next_page(&mut self) {
		let page = self.state.page + 1;
		let cards = read_cards(&mut self.shelves, &self.records, &self.pixelator, page);
		if cards.iter().any(|c| c.is_some()) {
			self.state.page = page;
			self.cards = cards;
			let _ = self
				.records
				.record_view_state(Self::STATE_KEY, &self.state)
				.inspect_err(|e| log::warn!("Error saving state: {e}"));
		}
	}

	fn sort_by_next(&mut self) {
		self.sort_by(match self.shelves.sort_by {
			SortBy::Opened => SortBy::Modified,
			SortBy::Modified => SortBy::Added,
			SortBy::Added => SortBy::Title,
			SortBy::Title => SortBy::Opened,
		});
	}

	fn sort_by(&mut self, sort_by: SortBy) {
		self.shelves.sort_by = sort_by;
		self.shelves.sort_books();
		self.cards = read_cards(
			&mut self.shelves,
			&self.records,
			&self.pixelator,
			self.state.page,
		);

		self.state.sort_by = self.shelves.sort_by;
		let _ = self
			.records
			.record_view_state(Self::STATE_KEY, &self.state)
			.inspect_err(|e| log::warn!("Error saving state: {e}"));
	}
}

fn read_cards(
	shelves: &mut Shelves,
	records: &RecordKeeperAssistant,
	pixelator: &PixelatorAssistant,
	page: u32,
) -> [Option<BookCard>; LIBRARY_LIST_SIZE] {
	let start = page * LIBRARY_LIST_SIZE as u32;
	let end = (1 + page) * LIBRARY_LIST_SIZE as u32;
	let book_ids = shelves.books(start..end);

	array::from_fn(|i| {
		let id = book_ids.get(i)?;

		if !shelves.thumbnails.contains(id) {
			match load_thumbnail(records, *id) {
				Ok(Some(img)) => {
					let _ = shelves
						.thumbnails
						.insert(pixelator, *id, img)
						.inspect_err(|e| log::error!("Thumbnail error: {e}"));
				}
				Ok(None) => {}
				Err(e) => {
					log::error!("Error loading thumbnail: {e}");
				}
			}
		}

		let book = shelves.book(*id)?;

		Some(BookCard::new(book, shelves.sort_by))
	})
}

#[derive(Debug, thiserror::Error)]
enum LoadThumbnailError {
	#[error(transparent)]
	RecordKeeper(#[from] RecordKeeperError),
	#[error("Error loading thumbnail: {0}")]
	Io(#[from] io::Error),
	#[error("Error decoding image: {0}")]
	Image(#[from] image::ImageError),
}

fn load_thumbnail(
	records: &RecordKeeperAssistant,
	id: BookId,
) -> Result<Option<image::RgbaImage>, LoadThumbnailError> {
	if let Some(thumbnail) = records.fetch_thumbnail(id)?
		&& let Some(path) = thumbnail.path.as_deref()
	{
		Ok(Some(ImageReader::open(path)?.decode()?.to_rgba8()))
	} else {
		Ok(None)
	}
}

#[derive(Clone, Copy)]
enum MenuAction {
	Exit,
	Scan,
	#[cfg(debug_assertions)]
	OpenExperiment,
}

impl OnAction<MenuAction> for LibraryView {
	fn on_action(&mut self, action: MenuAction) {
		match action {
			MenuAction::Exit => {
				self.bell.send_event(AppEvent::Exit);
			}
			MenuAction::Scan => {
				self.scribe.scan();
			}
			#[cfg(debug_assertions)]
			MenuAction::OpenExperiment => {
				self.bell.send_event(AppEvent::OpenExperiments);
			}
		}
	}
}

impl ViewHandle for LibraryView {
	fn draw<'a, 'b>(&'a mut self, mut painter: Painter<'b>) {
		let thumbnail_texture = painter
			.with_egui_texture(&self.shelves.thumbnails.pixmap)
			.inspect_err(|e| log::error!("With egui texture error: {e}"))
			.ok();

		painter.draw_ui(|ui| {
			let menu_items = &[
				MenuItem {
					icon: Icon::RefreshCw,
					description: "Scan",
					active: false,
					action: MenuAction::Scan,
				},
				#[cfg(debug_assertions)]
				MenuItem {
					icon: Icon::FlaskConical,
					description: "Experiment",
					active: false,
					action: MenuAction::OpenExperiment,
				},
				MenuItem {
					icon: Icon::LogOut,
					description: "Exit",
					active: false,
					action: MenuAction::Exit,
				},
			];

			let mut statusline = self.statusline.take().unwrap_or_default();
			statusline.clear();
			let page = self.state.page + 1;
			let books = self.shelves.books.len();
			let (full_pages, part_page) = (books / LIBRARY_LIST_SIZE, books % LIBRARY_LIST_SIZE);
			let pages = full_pages + part_page.min(1);
			let _ = write!(
				statusline,
				"{} {} / {}",
				self.shelves.sort_by.as_str(),
				page,
				pages
			);

			let working = self.scribe.working();
			let top_panel = Panel::top("top").show(ui, |ui| {
				MainMenuBar::new(self, menu_items)
					.with_loading(working)
					.with_status(Some(&statusline))
					.ui(ui)
			});
			self.statusline = Some(statusline);

			let is_top_open = top_panel.inner.context_menu_opened();

			let tools_response = Panel::bottom("bottom")
				.show(ui, |ui| {
					if is_top_open {
						ui.disable();
					}
					ui.vertical(|ui| {
						ui.add_space(5.0);
						let response = ui.horizontal(|ui| {
							let width = ui.available_width() - 80.;
							ui.centered_and_justified(|ui| {
								ui.set_width(width);
								tools(self, ui)
							})
							.inner
						});
						ui.add_space(3.0);
						response.inner
					})
					.inner
				})
				.inner;
			let is_open = is_top_open || tools_response.sort_menu_open;

			CentralPanel::default().show(ui, |ui| {
				if is_open {
					ui.disable();
				}

				let height = ui.available_height()
					- (LIBRARY_LIST_SIZE as f32 - 1.0) * ui.spacing().item_spacing.y;
				let card_height = height / LIBRARY_LIST_SIZE as f32;
				ui.vertical(|ui| {
					for card in self.cards.iter().flatten() {
						ui.allocate_ui([ui.available_width(), card_height].into(), |ui| {
							let thumb = thumbnail_texture.and_then(|texture| {
								self.shelves.thumbnails.get(&card.id).map(|r| {
									let width = texture.size.x;
									let height = texture.size.y;
									(
										egui::load::SizedTexture {
											id: texture.id,
											size: [r.width() as f32, r.height() as f32].into(),
										},
										egui::Rect {
											min: egui::Pos2 {
												x: r.xmin as f32 / width,
												y: r.ymin as f32 / height,
											},
											max: egui::Pos2 {
												x: r.xmax as f32 / width,
												y: r.ymax as f32 / height,
											},
										},
									)
								})
							});
							if ui.add(card.ui(thumb)).clicked() {
								self.bell.send_event(AppEvent::OpenReader(card.id));
							}
						});
					}
				})
			});
		});
	}

	fn event(&mut self, event: &AppEvent) -> EventResult {
		match event {
			AppEvent::BookUpdated(id) => {
				match self.records.fetch_book(*id) {
					Ok(book) => {
						self.shelves.update(book);
					}
					Err(e) => {
						log::error!("Error fetching book {id}: {e}");
						self.shelves.remove(*id);
					}
				};
				self.cards = read_cards(
					&mut self.shelves,
					&self.records,
					&self.pixelator,
					self.state.page,
				);
				EventResult::RequestRedraw
			}
			AppEvent::KeyUp => {
				self.next_page();
				EventResult::RequestRedraw
			}
			AppEvent::KeyDown => {
				self.prev_page();
				EventResult::RequestRedraw
			}
			_ => EventResult::None,
		}
	}

	fn gesture(&mut self, event: &crate::gestures::GestureEvent) -> GestureResult {
		match event.gesture {
			Gesture::Swipe(Direction::Right, _) => {
				self.prev_page();
				GestureResult::Consumed
			}
			Gesture::Swipe(Direction::Left, _) => {
				self.next_page();
				GestureResult::Consumed
			}
			_ => GestureResult::Unhandled,
		}
	}

	fn resize(&mut self, width: u32, height: u32) {
		let _ = (width, height);
	}

	fn rescale(&mut self, scale_factor: f32) {
		let _ = scale_factor;
	}
}

struct ToolResponse {
	sort_menu_open: bool,
}

fn tools(view: &mut LibraryView, ui: &mut egui::Ui) -> ToolResponse {
	let sort_menu = ui.columns(6, |columns| {
		columns[0].with_layout(
			egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
			|ui| {
				if ui
					.add(
						egui::Button::new(UiIcon::new(Icon::ArrowLeft).xlarge().build())
							.frame(true),
					)
					.clicked()
				{
					view.prev_page()
				}
			},
		);
		let sort_menu = columns[2]
			.centered_and_justified(|ui| {
				ui.menu_button(
					UiIcon::new(Icon::ArrowDownNarrowWide).xlarge().build(),
					|ui| {
						for sort_by in [
							SortBy::Modified,
							SortBy::Added,
							SortBy::Opened,
							SortBy::Title,
						] {
							let icon = match sort_by {
								SortBy::Modified => Icon::Save,
								SortBy::Added => Icon::FilePlus,
								SortBy::Opened => Icon::Eye,
								SortBy::Title => Icon::ArrowUpNarrowWide,
							};
							let color = if view.shelves.sort_by == sort_by {
								Color32::GRAY
							} else {
								Color32::BLACK
							};
							if ui
								.button(
									UiIcon::new(icon)
										.large()
										.text(sort_by.as_str())
										.color(color)
										.build(),
								)
								.clicked()
							{
								view.sort_by(sort_by);
							}
						}
					},
				)
			})
			.inner;
		columns[3].with_layout(
			egui::Layout::centered_and_justified(egui::Direction::RightToLeft),
			|ui| {
				if ui
					.add(
						egui::Button::new(
							UiIcon::new(Icon::RefreshCw)
								.xlarge()
								.color(if view.scribe.working() {
									Color32::GRAY
								} else {
									Color32::BLACK
								})
								.build(),
						)
						.frame(true),
					)
					.clicked()
					&& !view.scribe.working()
				{
					view.scribe.scan()
				}
			},
		);
		columns[5].centered_and_justified(|ui| {
			if ui
				.add(egui::Button::new(UiIcon::new(Icon::ArrowRight).xlarge().build()).frame(true))
				.clicked()
			{
				view.next_page()
			}
		});

		// Double click on button sorts by next
		if sort_menu.response.clicked() && !sort_menu.response.context_menu_opened() {
			view.sort_by_next()
		}

		sort_menu.inner
	});
	ToolResponse {
		sort_menu_open: sort_menu.is_some(),
	}
}

impl BookCard {
	fn new(book: &Book, sort_by: SortBy) -> Self {
		BookCard {
			id: book.id,
			title: book.title.clone(),
			author: book.author.clone(),
			percent_read: book.percent_read.unwrap_or_default(),
			sort_by,
			opened_at: book.opened_at,
			modified_at: book.modified_at,
			added_at: book.added_at,
		}
	}
}

struct BookCardUi<'a> {
	card: &'a BookCard,
	thumbnail: Option<(egui::load::SizedTexture, egui::Rect)>,
}

impl egui::Widget for BookCardUi<'_> {
	fn ui(self, ui: &mut egui::Ui) -> egui::Response {
		let card = self.card;
		ui.spacing_mut().item_spacing = Vec2::new(3., 3.);
		ui.group(|ui| {
			let height = ui.available_height();
			ui.horizontal(|ui| {
				let cover_width = height * 0.75;
				ui.allocate_ui([cover_width, height].into(), |ui| {
					ui.set_width(cover_width);
					ui.centered_and_justified(|ui| match self.thumbnail {
						Some((texture, uv)) => ui.add(
							egui::Image::new(texture)
								.shrink_to_fit()
								.maintain_aspect_ratio(true)
								.uv(uv),
						),
						None => ui.label(
							UiIcon::new(Icon::Book)
								.size(cover_width)
								.color(Color32::GRAY)
								.build(),
						),
					})
				});
				ui.separator();
				ui.vertical(|ui| {
					let author = card
						.author
						.as_deref()
						.map(String::as_str)
						.unwrap_or("Unknown");
					ui.label(RichText::new(author).size(theme::S_SIZE));

					let title = card
						.title
						.as_deref()
						.map(String::as_str)
						.unwrap_or("Unknown");
					ui.label(RichText::new(title).size(theme::L_SIZE));

					match card.sort_by {
						SortBy::Modified => {
							ui.label(
								RichText::new(format!(
									"Changed {}",
									card.modified_at.format("%e %b %H:%M")
								))
								.size(theme::S_SIZE),
							);
						}
						SortBy::Opened => {
							if let Some(opened_at) = card.opened_at {
								ui.label(
									RichText::new(format!(
										"Opened {}",
										opened_at.format("%e %b %H:%M")
									))
									.size(theme::S_SIZE),
								);
							} else {
								ui.label(RichText::new("Never opened").size(theme::S_SIZE));
							}
						}
						SortBy::Added => {
							ui.label(
								RichText::new(format!(
									"Added {}",
									card.added_at.format("%e %b %H:%M")
								))
								.size(theme::S_SIZE),
							);
						}
						SortBy::Title => {
							ui.label(
								RichText::new(format!(
									"Title {}",
									card.added_at.format("%e %b %H:%M")
								))
								.size(theme::S_SIZE),
							);
						}
					}

					ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
						let read_part = card.percent_read as f32 / 100.;
						ui.add(
							ProgressBar::new(read_part)
								.corner_radius(CornerRadius::ZERO)
								.fill(theme::SECONDARY_COLOR)
								.desired_height(3.),
						);
					});
				});
			});
			ui.interact(
				ui.min_rect(),
				ui.id().with(card.id.into_inner()),
				egui::Sense::click(),
			)
		})
		.inner
	}
}

impl BookCard {
	pub(crate) fn ui<'a>(
		&'a self,
		thumbnail: Option<(egui::load::SizedTexture, egui::Rect)>,
	) -> BookCardUi<'a> {
		BookCardUi {
			card: self,
			thumbnail,
		}
	}
}
