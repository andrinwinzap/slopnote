// Modules
pub mod animation;
pub mod config;
pub mod export;
pub mod import;
pub mod rendering;
pub mod snapshot;
pub mod strokecontent;
pub mod visual_debug;

// Re-exports
pub use animation::Animation;
pub use config::EngineConfig;
pub use config::EngineConfigShared;
pub use export::ExportPrefs;
pub use import::ImportPrefs;
pub use snapshot::EngineSnapshot;
pub use strokecontent::{LayeredStroke, StrokeContent};

// Imports
use crate::Image;
use crate::document::{Bookmark, Layout};
use crate::pens::PenMode;
use crate::pens::{Pen, PenStyle};
use crate::store::StrokeKey;
use crate::store::render_comp::{self, RenderCompState};
use crate::strokes::content::GeneratedContentImages;
use crate::strokes::textstroke::{TextAttribute, TextStyle};
use crate::{Camera, Document, PenHolder, StrokeStore};
use crate::{SelectionCollision, WidgetFlags};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::channel::{mpsc, oneshot};
use p2d::bounding_volume::{Aabb, BoundingVolume};
use p2d::math::Vector2;
use rnote_compose::eventresult::EventPropagation;
use rnote_compose::ext::AabbExt;
use rnote_compose::penevent::{PenEvent, ShortcutKey};
use rnote_compose::{Color, SplitOrder};
use serde::{Deserialize, Serialize};
use snapshot::Snapshotable;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tracing::error;

/// An immutable view into the engine, excluding the penholder.
#[derive(Debug)]
pub struct EngineView<'a> {
    pub tasks_tx: EngineTaskSender,
    pub config: &'a EngineConfig,
    pub document: &'a Document,
    pub store: &'a StrokeStore,
    pub camera: &'a Camera,
    #[cfg(feature = "ui")]
    pub audioplayer: &'a Option<crate::AudioPlayer>,
    pub animation: &'a Animation,
}

/// Constructs an `EngineView` from an identifier containing an `Engine` instance.
#[macro_export]
macro_rules! engine_view {
    ($engine:ident) => {
        $crate::engine::EngineView {
            tasks_tx: $engine.tasks_tx.clone(),
            config: &$engine.config.read(),
            document: &$engine.document,
            store: &$engine.store,
            camera: &$engine.camera,
            #[cfg(feature = "ui")]
            audioplayer: &$engine.audioplayer,
            animation: &$engine.animation,
        }
    };
}

/// A mutable view into the engine, excluding the penholder.
#[derive(Debug)]
pub struct EngineViewMut<'a> {
    pub tasks_tx: EngineTaskSender,
    pub config: &'a mut EngineConfig,
    pub document: &'a mut Document,
    pub store: &'a mut StrokeStore,
    pub camera: &'a mut Camera,
    #[cfg(feature = "ui")]
    pub audioplayer: &'a mut Option<crate::AudioPlayer>,
    pub animation: &'a mut Animation,
}

/// Constructs an `EngineViewMut` from an identifier containing an `Engine` instance.
#[macro_export]
macro_rules! engine_view_mut {
    ($engine:ident) => {
        $crate::engine::EngineViewMut {
            tasks_tx: $engine.tasks_tx.clone(),
            config: &mut $engine.config.write(),
            document: &mut $engine.document,
            store: &mut $engine.store,
            camera: &mut $engine.camera,
            #[cfg(feature = "ui")]
            audioplayer: &mut $engine.audioplayer,
            animation: &mut $engine.animation,
        }
    };
}

impl EngineViewMut<'_> {
    // Converts itself to the immutable view.
    pub(crate) fn as_im<'m>(&'m self) -> EngineView<'m> {
        EngineView::<'m> {
            tasks_tx: self.tasks_tx.clone(),
            config: self.config,
            document: self.document,
            store: self.store,
            camera: self.camera,
            #[cfg(feature = "ui")]
            audioplayer: self.audioplayer,
            animation: self.animation,
        }
    }
}

#[derive(Debug, Clone)]
/// An engine task, usually coming from a spawned thread and to be processed with [Engine::handle_engine_task].
pub enum EngineTask {
    /// Replace the images for rendering of the given stroke.
    ///
    /// The state of the render component should be set **before** spawning a thread, generating images and sending this task,
    /// to avoid spawning large amounts of already outdated rendering tasks when checking the render component's state on resize/zooming, etc. .
    UpdateStrokeWithImages {
        /// The stroke key.
        key: StrokeKey,
        /// The generated images.
        images: GeneratedContentImages,
        /// The image scale-factor the render task was using while generating the images.
        image_scale: f64,
    },
    /// Appends the images to the rendering of the given stroke.
    ///
    /// The state of the render component should be set **before** spawning a thread, generating images and sending this task,
    /// to avoid spawning large amounts of already outdated rendering tasks when checking the render component's state on resize/zooming, etc. .
    AppendImagesToStroke {
        /// The stroke key
        key: StrokeKey,
        /// The generated images
        images: GeneratedContentImages,
    },
    /// Requests that the typewriter cursor should be blinked/toggled
    BlinkTypewriterCursor,
    /// Requests that the currently drawn brush stroke should be recognized as a shape and replaced by it.
    ///
    /// Sent when the pen was held still at the end of a drawn stroke.
    BrushRecognizeShape,
    /// Change the permanent zoom to the given value
    Zoom(f64),
    /// Indicates that the application is quitting. Sent to quit the handler which receives the tasks.
    Quit,
}

#[derive(Debug, Clone)]
pub struct EngineTaskSender(mpsc::UnboundedSender<EngineTask>);

impl EngineTaskSender {
    pub fn send(&self, task: EngineTask) {
        if let Err(e) = self.0.unbounded_send(task) {
            let err = format!("{e:?}");
            error!(
                "Failed to send engine task {:?}, Err: {err}",
                e.into_inner()
            );
        }
    }
}

#[derive(Debug)]
pub struct EngineTaskReceiver(mpsc::UnboundedReceiver<EngineTask>);

impl EngineTaskReceiver {
    pub fn recv(&mut self) -> futures::stream::Next<'_, UnboundedReceiver<EngineTask>> {
        self.0.next()
    }
}

/// The engine.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default, rename = "engine")]
pub struct Engine {
    #[serde(rename = "config")]
    pub(crate) config: EngineConfigShared,
    #[serde(rename = "document")]
    pub document: Document,
    #[serde(rename = "store")]
    pub store: StrokeStore,
    #[serde(rename = "camera")]
    pub camera: Camera,
    #[serde(rename = "penholder")]
    pub penholder: PenHolder,

    #[cfg(feature = "ui")]
    #[serde(skip)]
    audioplayer: Option<crate::AudioPlayer>,
    #[serde(skip)]
    pub animation: Animation,
    // the task sender. Must not be modified, only cloned.
    #[serde(skip)]
    tasks_tx: EngineTaskSender,
    #[serde(skip)]
    tasks_rx: Option<EngineTaskReceiver>,
    // Background rendering
    #[serde(skip)]
    background_tile_image: Option<Image>,
    /// The texture of the tile image, kept so that panning does not make and upload a new one
    /// on every step.
    #[cfg(feature = "ui")]
    #[serde(skip)]
    background_tile_texture: Option<gtk4::gdk::MemoryTexture>,
    #[cfg(feature = "ui")]
    #[serde(skip)]
    background_rendernodes: Vec<gtk4::gsk::RenderNode>,
    /// What the ruler was last drawn for, and its image once it held still for a frame. It is the
    /// same until the ruler or the window changes, and a texture that stays the same is only
    /// uploaded once.
    #[cfg(feature = "ui")]
    #[serde(skip)]
    ruler_texture: std::cell::RefCell<Option<(Vec<f64>, Option<gtk4::gdk::MemoryTexture>)>>,
    // Origin indicator rendering
    #[serde(skip)]
    origin_indicator_image: Option<Image>,
    #[cfg(feature = "ui")]
    #[serde(skip)]
    origin_indicator_rendernode: Option<gtk4::gsk::RenderNode>,
    // The view (viewport center and zoom) before the most recent bookmark jump,
    // used for jumping back to it.
    #[serde(skip)]
    view_before_bookmark_jump: Option<Bookmark>,
    /// Where the most recent bookmark jump went, to continue from that bookmark even when the
    /// view could not be centered on it.
    last_bookmark_jump_pos: Option<Vector2>,
    // Bookmark indicator rendering
    //
    // Only the currently highlighted bookmark (e.g. hovered in the UI) gets an indicator drawn.
    #[serde(skip)]
    highlighted_bookmark: Option<usize>,
    #[serde(skip)]
    bookmark_indicator_image: Option<Image>,
    #[cfg(feature = "ui")]
    #[serde(skip)]
    bookmark_indicator_rendernodes: Vec<gtk4::gsk::RenderNode>,
}

impl Default for Engine {
    fn default() -> Self {
        let (tasks_tx, tasks_rx) = futures::channel::mpsc::unbounded::<EngineTask>();

        Self {
            config: EngineConfigShared(Arc::new(RwLock::new(EngineConfig::default()))),
            document: Document::default(),
            store: StrokeStore::default(),
            camera: Camera::default(),
            penholder: PenHolder::default(),

            #[cfg(feature = "ui")]
            audioplayer: None,
            animation: Animation::default(),
            tasks_tx: EngineTaskSender(tasks_tx),
            tasks_rx: Some(EngineTaskReceiver(tasks_rx)),
            background_tile_image: None,
            #[cfg(feature = "ui")]
            background_tile_texture: None,
            #[cfg(feature = "ui")]
            background_rendernodes: Vec::default(),
            #[cfg(feature = "ui")]
            ruler_texture: std::cell::RefCell::new(None),
            origin_indicator_image: None,
            #[cfg(feature = "ui")]
            origin_indicator_rendernode: None,
            view_before_bookmark_jump: None,
            last_bookmark_jump_pos: None,
            highlighted_bookmark: None,
            bookmark_indicator_image: None,
            #[cfg(feature = "ui")]
            bookmark_indicator_rendernodes: Vec::default(),
        }
    }
}

impl Engine {
    /// Where the ink of the brush stroke being drawn ends, in surface coordinates.
    ///
    /// For finding where the ink lags behind the pen.
    pub fn drawn_ink_end(&self) -> Option<Vector2> {
        let Pen::Brush(brush) = self.penholder.current_pen() else {
            return None;
        };
        let Some(crate::strokes::Stroke::BrushStroke(stroke)) =
            self.store.get_stroke_ref(brush.drawing_stroke_key()?)
        else {
            return None;
        };
        let end = stroke
            .path
            .segments
            .last()
            .map_or(stroke.path.start, |segment| segment.end());
        Some(self.camera.transform().transform_point2(end.pos))
    }

    pub(crate) const STROKE_BOUNDS_INTERSECTION_TOLERANCE: f64 = 1e-3;
    /// Distance (in surface coordinates) below which an added bookmark replaces an existing one.
    pub(crate) const BOOKMARK_MERGE_DIST: f64 = 32.0;

    /// Returns the engine's shared config handle (cheap to clone).
    pub fn engine_config(&self) -> &EngineConfigShared {
        &self.config
    }

    pub fn install_config(
        &mut self,
        config: &EngineConfigShared,
        data_dir: Option<PathBuf>,
    ) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();

        let pen_sounds = config.read().pen_sounds;

        self.config = config.clone();
        self.set_pen_sounds(pen_sounds, data_dir);

        widget_flags |= self
            .penholder
            .reinstall_pen_current_style(&mut engine_view_mut!(self));
        widget_flags |= self.doc_resize_to_fit_content();
        widget_flags.redraw = true;
        widget_flags.refresh_ui = true;
        widget_flags
    }

    pub fn engine_tasks_tx(&self) -> EngineTaskSender {
        self.tasks_tx.clone()
    }

    pub fn take_engine_tasks_rx(&mut self) -> Option<EngineTaskReceiver> {
        self.tasks_rx.take()
    }

    /// Whether pen sounds are enabled.
    pub fn pen_sounds(&self) -> bool {
        self.config.read().pen_sounds
    }

    /// Enables/disables the pen sounds.
    ///
    /// If pen sound should be enabled, the pkg data dir must be provided.
    pub fn set_pen_sounds(&mut self, pen_sounds: bool, pkg_data_dir: Option<PathBuf>) {
        self.config.write().pen_sounds = pen_sounds;

        #[cfg(feature = "ui")]
        {
            if pen_sounds {
                if let Some(pkg_data_dir) = pkg_data_dir {
                    // Only create and init a new audioplayer if it does not already exist
                    if self.audioplayer.is_none() {
                        self.audioplayer = match crate::AudioPlayer::new_init(pkg_data_dir) {
                            Ok(audioplayer) => Some(audioplayer),
                            Err(e) => {
                                error!(
                                    "Creating a new audioplayer failed while enabling pen sounds, Err: {e:?}"
                                );
                                None
                            }
                        }
                    }
                }
            } else {
                self.audioplayer.take();
            }
        }
        #[cfg(not(feature = "ui"))]
        {
            let _ = pkg_data_dir;
        }
    }

    pub fn optimize_epd(&self) -> bool {
        self.config.read().optimize_epd
    }

    /// Takes a snapshot of the current state.
    pub fn take_snapshot(&self) -> EngineSnapshot {
        let mut store_history_entry = self.store.create_history_entry();

        // Remove all trashed strokes
        let trashed_keys = store_history_entry
            .trash_components
            .iter()
            .filter_map(|(key, trash_comp)| if trash_comp.trashed { Some(key) } else { None })
            .collect::<Vec<StrokeKey>>();

        for key in trashed_keys {
            Arc::make_mut(&mut store_history_entry.stroke_components).remove(key);
        }

        EngineSnapshot {
            document: self.document.extract_snapshot_data(),
            camera: self.camera.extract_snapshot_data(),
            stroke_components: Arc::clone(&store_history_entry.stroke_components),
            chrono_components: Arc::clone(&store_history_entry.chrono_components),
            chrono_counter: store_history_entry.chrono_counter,
        }
    }

    /// Imports an engine snapshot. A save file should always be loaded with this method.
    pub fn load_snapshot(&mut self, snapshot: EngineSnapshot) -> WidgetFlags {
        self.document = snapshot.document.extract_snapshot_data();
        let free_panning = self.camera.free_panning();
        self.camera = snapshot.camera.extract_snapshot_data();
        self.camera.set_free_panning(free_panning);
        let mut widget_flags = self.store.import_from_snapshot(&snapshot)
            | self.doc_resize_autoexpand()
            | self.current_pen_update_state()
            | self.background_rendering_regenerate()
            | self.update_content_rendering_current_viewport();
        widget_flags.refresh_ui = true;
        widget_flags.view_modified = true;
        widget_flags
    }

    /// Records the current store state and saves it as a history entry.
    pub fn record(&mut self, now: Instant) -> WidgetFlags {
        self.store.record(now)
    }

    /// Update the state of the latest history entry with the current document state.
    pub fn update_latest_history_entry(&mut self, now: Instant) -> WidgetFlags {
        self.store.update_latest_history_entry(now)
    }

    /// Undo the latest changes.
    pub fn undo(&mut self, now: Instant) -> WidgetFlags {
        self.store.undo(now)
            | self.doc_resize_autoexpand()
            | self.current_pen_update_state()
            | self.update_rendering_current_viewport()
    }

    /// Redo the latest changes.
    pub fn redo(&mut self, now: Instant) -> WidgetFlags {
        self.store.redo(now)
            | self.doc_resize_autoexpand()
            | self.current_pen_update_state()
            | self.update_rendering_current_viewport()
    }

    pub fn can_undo(&self) -> bool {
        self.store.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.store.can_redo()
    }

    // Clears the entire engine.
    pub fn clear(&mut self) -> WidgetFlags {
        self.store.clear() | self.current_pen_update_state() | self.return_to_origin(None)
    }

    /// Handle a received task from tasks_rx.
    /// Returns [WidgetFlags] to indicate what needs to be updated in the UI.
    ///
    /// An example of how to use it:
    /// ```rust, ignore
    ///
    /// glib::spawn_future_local(clone!(@weak canvas, @weak appwindow => async move {
    ///    let mut task_rx = canvas.engine_mut().regenerate_channel();
    ///
    ///    loop {
    ///        if let Some(task) = task_rx.next().await {
    ///            let (widget_flags, quit) = canvas.engine_mut().handle_engine_task(task);
    ///            canvas.emit_handle_widget_flags(widget_flags);
    ///
    ///            if quit {
    ///                break;
    ///            }
    ///        }
    ///    }
    /// }));
    /// ```
    pub fn handle_engine_task(&mut self, task: EngineTask) -> (WidgetFlags, bool) {
        let mut widget_flags = WidgetFlags::default();
        let mut quit = false;

        match task {
            EngineTask::UpdateStrokeWithImages {
                key,
                images,
                image_scale,
            } => {
                if let Some(state) = self.store.render_comp_state(key) {
                    match state {
                        RenderCompState::Complete | RenderCompState::ForViewport(_) => {
                            // The rendering was already regenerated in the meantime,
                            // so we just discard the render task result
                        }
                        RenderCompState::BusyRenderingInTask => {
                            if (self.camera.image_scale()
                                - render_comp::RENDER_IMAGE_SCALE_TOLERANCE
                                ..self.camera.image_scale()
                                    + render_comp::RENDER_IMAGE_SCALE_TOLERANCE)
                                .contains(&image_scale)
                            {
                                // Only when the image scale is roughly the same as when the render task was started,
                                // the new images are considered valid and can replace the old.
                                self.store.replace_rendering_with_images(key, images);
                            }
                            widget_flags.redraw = true;
                        }
                        RenderCompState::Dirty => {
                            // If the state was flagged dirty in the meantime,
                            // it is expected that retriggering rendering will be handled elsewhere
                        }
                    }
                }
            }
            EngineTask::AppendImagesToStroke { key, images } => {
                self.store.append_rendering_images(key, images);
                widget_flags.redraw = true;
            }
            EngineTask::BlinkTypewriterCursor => {
                if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
                    typewriter.toggle_cursor_visibility();
                    widget_flags.redraw = true;
                }
            }
            EngineTask::BrushRecognizeShape => {
                if let Pen::Brush(brush) = self.penholder.current_pen_mut() {
                    widget_flags |= brush.recognize_shape_on_hold(&mut engine_view_mut!(self));
                }
            }
            EngineTask::Zoom(zoom) => {
                widget_flags |= self.camera.zoom_temporarily_to(1.0) | self.camera.zoom_to(zoom);

                let all_strokes = self.store.stroke_keys_unordered();
                self.store.set_rendering_dirty_for_strokes(&all_strokes);
                widget_flags |= self.doc_resize_autoexpand()
                    | self.background_rendering_regenerate()
                    | self.update_rendering_current_viewport();
            }
            EngineTask::Quit => {
                widget_flags |= self.set_active(false);
                quit = true;
            }
        }

        (widget_flags, quit)
    }

    /// Handle a pen event.
    pub fn handle_pen_event(
        &mut self,
        event: PenEvent,
        pen_mode: Option<PenMode>,
        now: Instant,
    ) -> (EventPropagation, WidgetFlags) {
        self.penholder
            .handle_pen_event(event, pen_mode, now, &mut engine_view_mut!(self))
    }

    /// Handle a pressed shortcut key.
    pub fn handle_pressed_shortcut_key(
        &mut self,
        shortcut_key: ShortcutKey,
        now: Instant,
    ) -> (EventPropagation, WidgetFlags) {
        self.penholder
            .handle_pressed_shortcut_key(shortcut_key, now, &mut engine_view_mut!(self))
    }

    /// Change the pen style.
    pub fn change_pen_style(&mut self, new_style: PenStyle) -> WidgetFlags {
        self.penholder
            .change_style(new_style, &mut engine_view_mut!(self))
    }

    /// Change the pen style (temporary) override.
    pub fn change_pen_style_override(
        &mut self,
        new_style_override: Option<PenStyle>,
    ) -> WidgetFlags {
        self.penholder
            .change_style_override(new_style_override, &mut engine_view_mut!(self))
    }

    /// Change the pen mode. Relevant for stylus input.
    pub fn change_pen_mode(&mut self, pen_mode: PenMode) -> WidgetFlags {
        self.penholder
            .change_pen_mode(pen_mode, &mut engine_view_mut!(self))
    }

    /// Reinstall the pen in the current style.
    pub fn reinstall_pen_current_style(&mut self) -> WidgetFlags {
        self.penholder
            .reinstall_pen_current_style(&mut engine_view_mut!(self))
    }

    /// Set the engine active or inactive.
    pub fn set_active(&mut self, active: bool) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if active {
            widget_flags |= self.reinstall_pen_current_style()
                | self.background_rendering_regenerate()
                | self.update_content_rendering_current_viewport();
            widget_flags.view_modified = true;
        } else {
            widget_flags |= self.clear_rendering() | self.penholder.deinit_current_pen();
        }
        widget_flags
    }

    /// Generate bounds for each page on the document which contains content.
    pub fn pages_bounds_w_content(&self, split_order: SplitOrder) -> Vec<Aabb> {
        let doc_bounds = self.document.bounds();
        let keys = self.store.stroke_keys_as_rendered();

        let strokes_bounds = self.store.strokes_bounds(&keys);

        let pages_bounds = doc_bounds
            .split_extended_origin_aligned(self.document.config.format.size(), split_order)
            .into_iter()
            .filter(|page_bounds| {
                // Filter the pages out that don't intersect with any stroke
                strokes_bounds.iter().any(|stroke_bounds| {
                    stroke_bounds.intersects_w_tolerance(
                        page_bounds,
                        Self::STROKE_BOUNDS_INTERSECTION_TOLERANCE,
                    )
                })
            })
            .collect::<Vec<Aabb>>();

        if pages_bounds.is_empty() {
            // If no page has content, return the origin page
            vec![Aabb::new(Vector2::ZERO, self.document.config.format.size())]
        } else {
            pages_bounds
        }
    }

    /// Generates bounds which contain all pages on the doc with content, extended to fit the current format.
    pub fn bounds_w_content_extended(&self) -> Option<Aabb> {
        let pages_bounds = self.pages_bounds_w_content(SplitOrder::default());

        if pages_bounds.is_empty() {
            return None;
        }

        Some(
            pages_bounds
                .into_iter()
                .fold(Aabb::new_invalid(), |prev, next| prev.merged(&next)),
        )
    }

    /// First zoom temporarily and then permanently after a timeout.
    ///
    /// Repeated calls to this function reset the timeout.
    pub fn zoom_w_timeout(&mut self, zoom: f64) -> WidgetFlags {
        self.camera.zoom_w_timeout(zoom, self.tasks_tx.clone())
    }

    pub fn set_scale_factor(&mut self, scale_factor: f64) -> WidgetFlags {
        self.store
            .set_rendering_dirty_for_strokes(&self.store.stroke_keys_as_rendered());
        self.camera.set_scale_factor(scale_factor)
            | self.background_rendering_regenerate()
            | self.update_content_rendering_current_viewport()
    }

    /// Resizes the doc to the format and to fit all strokes.
    ///
    /// Background rendering then needs to be updated.
    pub fn doc_resize_to_fit_content(&mut self) -> WidgetFlags {
        let widget_flags = self
            .document
            .resize_to_fit_content(&self.store, &self.camera);
        widget_flags | self.update_rendering_current_viewport()
    }

    pub fn return_to_origin(&mut self, parent_width: Option<f64>) -> WidgetFlags {
        let zoom = self.camera.zoom();
        let new_offset = if let Some(parent_width) = parent_width {
            if self.document.config.format.width() * zoom <= parent_width {
                Vector2::new(
                    (self.document.config.format.width() * 0.5 * zoom) - parent_width * 0.5,
                    -Document::SHADOW_WIDTH * zoom,
                )
            } else {
                // If the zoomed format width is larger than the displayed surface, we zoom to a fixed origin
                Vector2::new(
                    -Document::SHADOW_WIDTH * zoom,
                    -Document::SHADOW_WIDTH * zoom,
                )
            }
        } else {
            Vector2::new(
                -Document::SHADOW_WIDTH * zoom,
                -Document::SHADOW_WIDTH * zoom,
            )
        };
        self.camera_set_rotation(0.0, 0.0) | self.camera_set_offset_expand(new_offset)
    }

    /// Adds a bookmark for the current view (viewport center and zoom).
    ///
    /// An already existing bookmark close to the current viewport center is replaced,
    /// avoiding multiple stacked bookmarks in the same location.
    pub fn add_bookmark(&mut self) -> WidgetFlags {
        let bookmark = Bookmark {
            pos: self.camera.viewport_center(),
            zoom: self.camera.total_zoom(),
            rotation: self.camera.rotation(),
            ..Default::default()
        };
        let merge_dist = Self::BOOKMARK_MERGE_DIST / self.camera.total_zoom();
        self.document
            .bookmarks
            .retain(|b| (b.pos - bookmark.pos).length() > merge_dist);
        self.document.bookmarks.push(bookmark);

        let mut widget_flags = self.update_background_rendering_current_viewport();
        widget_flags.store_modified = true;
        widget_flags
    }

    /// Removes the bookmark closest to the viewport center that is inside the current viewport.
    ///
    /// Returns None when there is no bookmark in the current viewport.
    pub fn remove_bookmark_in_viewport(&mut self) -> Option<WidgetFlags> {
        let viewport = self.camera.viewport();
        let center = self.camera.viewport_center();
        let (i, _) = self
            .document
            .bookmarks
            .iter()
            .enumerate()
            .filter(|(_, b)| viewport.contains_local_point(b.pos))
            .min_by(|(_, a), (_, b)| {
                (a.pos - center)
                    .length()
                    .total_cmp(&(b.pos - center).length())
            })?;
        self.document.bookmarks.remove(i);

        let mut widget_flags = self.update_background_rendering_current_viewport();
        widget_flags.store_modified = true;
        Some(widget_flags)
    }

    /// Jumps to the bookmark adjacent to the current viewport center,
    /// in document order (rows top to bottom, then left to right), wrapping around.
    ///
    /// Returns None when the document has no bookmarks.
    pub fn jump_to_adjacent_bookmark(&mut self, forward: bool) -> Option<WidgetFlags> {
        // Tolerance when comparing the viewport center against bookmark positions, so that jumping
        // continues from the bookmark that was jumped to previously.
        const POS_TOLERANCE: f64 = 1.0;

        let cmp_keys = |a: (f64, f64), b: (f64, f64)| -> std::cmp::Ordering {
            if (a.0 - b.0).abs() > POS_TOLERANCE {
                return a.0.total_cmp(&b.0);
            }
            if (a.1 - b.1).abs() > POS_TOLERANCE {
                return a.1.total_cmp(&b.1);
            }
            std::cmp::Ordering::Equal
        };

        if self.document.bookmarks.is_empty() {
            return None;
        }
        let mut bookmarks = self.document.bookmarks.clone();
        bookmarks.sort_by(|a, b| a.order_cmp(b));

        let mut center = self.camera.viewport_center();
        // The view is limited to the document after a jump, so it is not always centered on the
        // bookmark it went to. When it still is where that jump left it, it counts as being there.
        if let Some(target) = self.last_bookmark_jump_pos {
            let mut camera = self.camera.clone();
            let _ = camera.set_viewport_center(target);
            let offset = camera.offset();
            let _ = camera.set_offset(offset, &self.document);
            if (camera.viewport_center() - center).length() <= POS_TOLERANCE {
                center = target;
            }
        }
        let current_key = (center[1], center[0]);
        let target = if forward {
            bookmarks
                .iter()
                .find(|b| cmp_keys(b.order_key(), current_key).is_gt())
                .or_else(|| bookmarks.first())
        } else {
            bookmarks
                .iter()
                .rev()
                .find(|b| cmp_keys(b.order_key(), current_key).is_lt())
                .or_else(|| bookmarks.last())
        }
        .cloned()?;

        Some(self.jump_to_bookmark(target))
    }

    /// The document bookmarks together with their indices into [Document]'s bookmarks,
    /// sorted in document order (rows top to bottom, then left to right).
    pub fn bookmarks_in_document_order(&self) -> Vec<(usize, Bookmark)> {
        let mut bookmarks: Vec<(usize, Bookmark)> = self
            .document
            .bookmarks
            .iter()
            .cloned()
            .enumerate()
            .collect();
        bookmarks.sort_by(|(_, a), (_, b)| a.order_cmp(b));
        bookmarks
    }

    /// Jumps to the bookmark at `index` into [Document]'s bookmarks.
    ///
    /// Returns None when the index is out of bounds.
    pub fn jump_to_bookmark_at(&mut self, index: usize) -> Option<WidgetFlags> {
        let bookmark = self.document.bookmarks.get(index)?.clone();
        Some(self.jump_to_bookmark(bookmark))
    }

    /// Renames the bookmark at `index` into [Document]'s bookmarks.
    ///
    /// Returns None when the index is out of bounds.
    pub fn rename_bookmark_at(&mut self, index: usize, name: String) -> Option<WidgetFlags> {
        let bookmark = self.document.bookmarks.get_mut(index)?;
        bookmark.name = name;

        let mut widget_flags = WidgetFlags::default();
        widget_flags.store_modified = true;
        Some(widget_flags)
    }

    /// Removes the bookmark at `index` into [Document]'s bookmarks.
    ///
    /// Returns None when the index is out of bounds.
    pub fn remove_bookmark_at(&mut self, index: usize) -> Option<WidgetFlags> {
        if index >= self.document.bookmarks.len() {
            return None;
        }
        self.document.bookmarks.remove(index);

        let mut widget_flags = self.update_background_rendering_current_viewport();
        widget_flags.store_modified = true;
        Some(widget_flags)
    }

    /// Sets the bookmark (by index into [Document]'s bookmarks) whose indicator gets drawn on the canvas,
    /// or None to hide all bookmark indicators.
    pub fn set_highlighted_bookmark(&mut self, index: Option<usize>) -> WidgetFlags {
        if self.highlighted_bookmark == index {
            return WidgetFlags::default();
        }
        self.highlighted_bookmark = index;
        self.update_background_rendering_current_viewport()
    }

    /// Jumps back to the view (viewport center and zoom) before the most recent bookmark jump.
    ///
    /// Jumping back is itself a bookmark jump, so activating it repeatedly toggles
    /// between the two most recent views.
    ///
    /// Returns None when no bookmark jump happened yet.
    pub fn bookmark_jump_back(&mut self) -> Option<WidgetFlags> {
        let view = self.view_before_bookmark_jump.clone()?;
        Some(self.jump_to_bookmark(view))
    }

    /// Restores the view of the given bookmark (viewport center and zoom).
    ///
    /// Remembers the current view for jumping back to it.
    fn jump_to_bookmark(&mut self, bookmark: Bookmark) -> WidgetFlags {
        self.view_before_bookmark_jump = Some(Bookmark {
            pos: self.camera.viewport_center(),
            zoom: self.camera.total_zoom(),
            rotation: self.camera.rotation(),
            ..Default::default()
        });
        self.last_bookmark_jump_pos = Some(bookmark.pos);

        // Zooming renders every stroke again, which is only needed when the zoom changes.
        let zoom = bookmark.zoom.clamp(Camera::ZOOM_MIN, Camera::ZOOM_MAX);
        let mut widget_flags = if (zoom - self.camera.total_zoom()).abs() > f64::EPSILON * zoom {
            self.zoom_w_timeout(zoom)
        } else {
            WidgetFlags::default()
        };
        if self.camera.rotation_enabled() && bookmark.rotation != self.camera.rotation() {
            widget_flags |= self.camera.set_rotation(bookmark.rotation, 0.0);
        }
        widget_flags |= self.camera.set_viewport_center(bookmark.pos);
        widget_flags |= self.doc_expand_autoexpand();
        widget_flags | self.update_rendering_current_viewport()
    }

    /// Resize the doc when in autoexpanding layouts. called e.g. when finishing a new stroke.
    ///
    /// Background rendering then needs to be updated.
    pub fn doc_resize_autoexpand(&mut self) -> WidgetFlags {
        let widget_flags = self.document.resize_autoexpand(&self.store, &self.camera);
        widget_flags | self.update_rendering_current_viewport()
    }

    /// Expand the doc to the camera when in autoexpanding layouts. called e.g. when dragging with touch.
    ///
    /// Background and content rendering then need to be updated.
    pub fn doc_expand_autoexpand(&mut self) -> WidgetFlags {
        self.document.expand_autoexpand(&self.camera, &self.store)
    }

    /// Add a page to the document when in fixed size layout.
    ///
    /// Document layout must be set to fixed-size.
    pub fn doc_add_page_fixed_size(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if self.document.add_page_fixed_size() {
            widget_flags |= self.update_rendering_current_viewport();
            widget_flags.resize = true;
        }
        widget_flags
    }

    /// Remove a page from the document when in fixed size layout.
    ///
    /// Document layout must be set to fixed-size.
    pub fn doc_remove_page_fixed_size(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if self.document.remove_page_fixed_size() {
            self.store.set_trashed_keys(
                &self
                    .store
                    .keys_below_y(self.document.y + self.document.height),
                true,
            );
            widget_flags |= self.record(Instant::now()) | self.update_rendering_current_viewport();
            widget_flags.resize = true;
        }
        widget_flags
    }

    /// Update the viewport offset of the camera, clamped to mins and maxs values depending on the document layout.
    ///
    /// Background and content rendering then need to be updated.
    pub fn camera_set_offset(&mut self, offset: Vector2) -> WidgetFlags {
        self.camera.set_offset(offset, &self.document)
    }

    /// Update the viewport offset of the camera, clamped to mins and maxs values depending on the document layout.
    ///
    /// Expands the document when in autoexpanding layouts.
    ///
    /// Background and content rendering then need to be updated.
    pub fn camera_set_offset_expand(&mut self, offset: Vector2) -> WidgetFlags {
        let widget_flags = self.camera.set_offset(offset, &self.document);
        widget_flags | self.doc_expand_autoexpand()
    }

    /// Update the viewport size of the camera.
    ///
    /// Background and content rendering then need to be updated.
    pub fn camera_set_size(&mut self, size: Vector2) -> WidgetFlags {
        self.camera.set_size(size)
    }

    /// The minimum and maximum surface bounds (document including overshoot) in surface coordinate space.
    pub fn camera_surface_mins_maxs(&self) -> (Vector2, Vector2) {
        self.camera.surface_mins_maxs(&self.document)
    }

    /// Update the viewport rotation of the camera.
    ///
    /// Background and content rendering then need to be updated.
    ///
    /// `level_snap` is how close to level, in radians, the rotation has to be to snap to zero.
    pub fn camera_set_rotation(&mut self, rotation: f64, level_snap: f64) -> WidgetFlags {
        self.camera.set_rotation(rotation, level_snap)
    }

    /// Update the current pen with the current engine state.
    ///
    /// Needs to be called when the engine state was changed outside of pen events.
    /// ( e.g. trash all strokes, set strokes selected, etc. )
    pub fn current_pen_update_state(&mut self) -> WidgetFlags {
        self.penholder
            .current_pen_update_state(&mut engine_view_mut!(self))
    }

    /// Fetch clipboard content from the current pen.
    #[allow(clippy::type_complexity)]
    pub fn fetch_clipboard_content(
        &self,
    ) -> oneshot::Receiver<anyhow::Result<(Vec<(Vec<u8>, String)>, WidgetFlags)>> {
        self.penholder.fetch_clipboard_content(&engine_view!(self))
    }

    /// Cut clipboard content from the current pen.
    #[allow(clippy::type_complexity)]
    pub fn cut_clipboard_content(
        &mut self,
    ) -> oneshot::Receiver<anyhow::Result<(Vec<(Vec<u8>, String)>, WidgetFlags)>> {
        self.penholder
            .cut_clipboard_content(&mut engine_view_mut!(self))
    }

    pub fn set_doc_layout(&mut self, layout: Layout) -> WidgetFlags {
        if self.document.config.layout != layout {
            self.document.config.layout = layout;
            self.doc_resize_to_fit_content()
        } else {
            self.doc_resize_autoexpand()
        }
    }

    pub fn select_all_strokes(&mut self) -> WidgetFlags {
        let widget_flags = self.change_pen_style(PenStyle::Selector);
        self.store
            .set_selected_keys(&self.store.stroke_keys_as_rendered(), true);
        widget_flags
            | self.current_pen_update_state()
            | self.doc_resize_autoexpand()
            | self.record(Instant::now())
            | self.update_rendering_current_viewport()
    }

    pub fn deselect_all_strokes(&mut self) -> WidgetFlags {
        let widget_flags = self.change_pen_style(PenStyle::Selector);
        self.store
            .set_selected_keys(&self.store.selection_keys_as_rendered(), false);
        widget_flags
            | self.current_pen_update_state()
            | self.doc_resize_autoexpand()
            | self.record(Instant::now())
            | self.update_rendering_current_viewport()
    }

    pub fn select_with_bounds(
        &mut self,
        bounds: Aabb,
        collision: SelectionCollision,
    ) -> WidgetFlags {
        let select = match collision {
            SelectionCollision::Contains => self.store.stroke_keys_as_rendered_in_bounds(bounds),
            SelectionCollision::Intersects => self
                .store
                .stroke_keys_as_rendered_intersecting_bounds(bounds),
        };
        self.store.set_selected_keys(&select, true);
        self.doc_resize_autoexpand()
            | self.record(Instant::now())
            | self.update_rendering_current_viewport()
    }

    pub fn duplicate_selection(&mut self) -> WidgetFlags {
        let new_selected = self.store.duplicate_selection();
        self.store.update_geometry_for_strokes(&new_selected);
        self.current_pen_update_state()
            | self.doc_resize_autoexpand()
            | self.record(Instant::now())
            | self.update_rendering_current_viewport()
    }

    pub fn trash_selection(&mut self) -> WidgetFlags {
        let selection_keys = self.store.selection_keys_as_rendered();
        self.store.set_trashed_keys(&selection_keys, true);
        self.current_pen_update_state()
            | self.doc_resize_autoexpand()
            | self.record(Instant::now())
            | self.update_rendering_current_viewport()
    }

    pub fn nothing_selected(&self) -> bool {
        self.store.selection_keys_unordered().is_empty()
    }

    pub fn change_selection_stroke_colors(&mut self, stroke_color: Color) -> WidgetFlags {
        self.store
            .change_stroke_colors(&self.store.selection_keys_as_rendered(), stroke_color)
            | self.record(Instant::now())
            | self.update_content_rendering_current_viewport()
    }

    pub fn change_selection_fill_colors(&mut self, fill_color: Color) -> WidgetFlags {
        self.store
            .change_fill_colors(&self.store.selection_keys_as_rendered(), fill_color)
            | self.record(Instant::now())
            | self.update_content_rendering_current_viewport()
    }

    pub fn invert_selection_colors(&mut self) -> WidgetFlags {
        self.store
            .invert_color_brightness(&self.store.selection_keys_as_rendered())
            | self.record(Instant::now())
            | self.update_content_rendering_current_viewport()
    }

    pub fn text_selection_change_style<F>(&mut self, modify_func: F) -> WidgetFlags
    where
        F: FnOnce(&mut TextStyle),
    {
        let mut widget_flags = WidgetFlags::default();
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            widget_flags |= typewriter
                .change_text_style_in_modifying_stroke(modify_func, &mut engine_view_mut!(self))
        }
        widget_flags
    }

    pub fn text_selection_remove_attributes(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            widget_flags |=
                typewriter.remove_text_attributes_current_selection(&mut engine_view_mut!(self))
        }
        widget_flags
    }

    pub fn text_select_closest_word(&mut self) {
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            typewriter.select_closest_word(&mut engine_view_mut!(self))
        }
    }

    pub fn text_select_closest_line(&mut self) {
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            typewriter.select_closest_line(&mut engine_view_mut!(self))
        }
    }

    pub fn text_selection_toggle_attribute(
        &mut self,
        text_attribute: TextAttribute,
    ) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            widget_flags |= typewriter.toggle_text_attribute_current_selection(
                text_attribute,
                &mut engine_view_mut!(self),
            )
        }
        widget_flags
    }

    pub fn text_selection_add_attribute(&mut self, text_attribute: TextAttribute) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            widget_flags |= typewriter
                .add_text_attribute_current_selection(text_attribute, &mut engine_view_mut!(self))
        }
        widget_flags
    }

    pub fn text_change_color(&mut self, color: Color) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        if let Pen::Typewriter(typewriter) = self.penholder.current_pen_mut() {
            if typewriter.selection_range().is_some() {
                widget_flags |= typewriter.replace_text_attribute_current_selection(
                    TextAttribute::TextColor(color),
                    &mut engine_view_mut!(self),
                )
            } else {
                widget_flags |= typewriter.change_text_style_in_modifying_stroke(
                    |style| style.color = color,
                    &mut engine_view_mut!(self),
                )
            }
        }
        widget_flags
    }

    /// Handle a requested animation frame.
    ///
    /// Can request another frame using `EngineViewMut#animation.claim_frame()`.
    pub fn handle_animation_frame(&mut self) {
        self.penholder
            .handle_animation_frame(&mut engine_view_mut!(self));
    }

    /// The coordinate system that can currently be edited.
    pub fn coord_system_edit(&self) -> Option<crate::pens::CoordSystemEdit> {
        match self.penholder.current_pen() {
            Pen::Shaper(shaper) => shaper.coord_system_edit(),
            _ => None,
        }
    }

    /// Change how the coordinate system being edited is marked: its ticks, and the ends of its
    /// axes.
    pub fn coord_system_update(
        &mut self,
        settings: crate::pens::CoordSystemSettings,
    ) -> WidgetFlags {
        match self.penholder.current_pen_mut() {
            Pen::Shaper(shaper) => {
                shaper.update_coord_system(settings, &mut engine_view_mut!(self))
            }
            _ => WidgetFlags::default(),
        }
    }

    /// Finish editing the coordinate system.
    pub fn coord_system_finish(&mut self) -> WidgetFlags {
        match self.penholder.current_pen_mut() {
            Pen::Shaper(shaper) => shaper.finish_coord_system_edit(&mut engine_view_mut!(self)),
            _ => WidgetFlags::default(),
        }
    }

    pub fn current_pen_style_w_override(&self) -> PenStyle {
        self.penholder
            .current_pen_style_w_override(&engine_view!(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn engine_w_viewport_center(center: Vector2) -> Engine {
        let mut engine = Engine::default();
        let _ = engine.camera.set_viewport_center(center);
        engine
    }

    #[test]
    fn add_bookmark_replaces_close_existing() {
        let mut engine = engine_w_viewport_center(Vector2::new(100.0, 100.0));

        let _ = engine.add_bookmark();
        assert_eq!(engine.document.bookmarks.len(), 1);

        // adding another bookmark close to the existing one replaces it
        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(105.0, 100.0));
        let _ = engine.add_bookmark();
        assert_eq!(engine.document.bookmarks.len(), 1);
        assert_relative_eq!(engine.document.bookmarks[0].pos, Vector2::new(105.0, 100.0));

        // adding a bookmark further away keeps both
        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(500.0, 100.0));
        let _ = engine.add_bookmark();
        assert_eq!(engine.document.bookmarks.len(), 2);
    }

    #[test]
    fn remove_bookmark_in_viewport() {
        let mut engine = engine_w_viewport_center(Vector2::new(100.0, 100.0));
        let _ = engine.add_bookmark();

        // viewport is centered far away from the bookmark, nothing to remove
        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(5000.0, 5000.0));
        assert!(engine.remove_bookmark_in_viewport().is_none());
        assert_eq!(engine.document.bookmarks.len(), 1);

        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(120.0, 100.0));
        assert!(engine.remove_bookmark_in_viewport().is_some());
        assert!(engine.document.bookmarks.is_empty());
    }

    #[test]
    fn jump_to_adjacent_bookmark_cycles_in_document_order() {
        let mut engine = Engine::default();
        assert!(engine.jump_to_adjacent_bookmark(true).is_none());

        for pos in [
            Vector2::new(200.0, 900.0),
            Vector2::new(700.0, 100.0),
            Vector2::new(100.0, 100.0),
        ] {
            let _ = engine.camera.set_viewport_center(pos);
            let _ = engine.add_bookmark();
        }

        // The camera currently is at the last added bookmark (100.0, 100.0).
        // Jumping forward visits the bookmarks in document order (top to bottom, left to right) and wraps around.
        for expected_pos in [
            Vector2::new(700.0, 100.0),
            Vector2::new(200.0, 900.0),
            Vector2::new(100.0, 100.0),
            Vector2::new(700.0, 100.0),
        ] {
            assert!(engine.jump_to_adjacent_bookmark(true).is_some());
            assert_relative_eq!(engine.camera.viewport_center(), expected_pos);
        }

        // jumping backwards reverses the order, wrapping around to the bottom-most bookmark
        for expected_pos in [Vector2::new(100.0, 100.0), Vector2::new(200.0, 900.0)] {
            assert!(engine.jump_to_adjacent_bookmark(false).is_some());
            assert_relative_eq!(engine.camera.viewport_center(), expected_pos);
        }
    }

    #[test]
    fn bookmark_jump_restores_rotation() {
        let mut engine = Engine::default();
        let _ = engine.camera.set_rotation(std::f64::consts::FRAC_PI_2, 0.0);
        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(100.0, 100.0));
        let _ = engine.add_bookmark();

        let _ = engine.camera.set_rotation(0.0, 0.0);
        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(3000.0, 4000.0));
        assert!(engine.jump_to_adjacent_bookmark(true).is_some());
        assert_relative_eq!(engine.camera.rotation(), std::f64::consts::FRAC_PI_2);
        assert_relative_eq!(
            engine.camera.viewport_center(),
            Vector2::new(100.0, 100.0),
            epsilon = 1e-9
        );

        // jumping back restores the level view
        assert!(engine.bookmark_jump_back().is_some());
        assert_relative_eq!(engine.camera.rotation(), 0.0);

        // with rotation turned off, jumps keep the view level
        engine.camera.set_rotation_enabled(false);
        assert!(engine.bookmark_jump_back().is_some());
        assert_relative_eq!(engine.camera.rotation(), 0.0);
    }

    #[test]
    fn bookmark_jump_back_toggles_between_last_two_views() {
        let mut engine = engine_w_viewport_center(Vector2::new(100.0, 100.0));
        let _ = engine.add_bookmark();

        // no bookmark jump happened yet
        assert!(engine.bookmark_jump_back().is_none());

        let _ = engine
            .camera
            .set_viewport_center(Vector2::new(3000.0, 4000.0));
        assert!(engine.jump_to_adjacent_bookmark(true).is_some());
        assert_relative_eq!(engine.camera.viewport_center(), Vector2::new(100.0, 100.0));

        // jumping back restores the view from before the jump, repeating it toggles
        assert!(engine.bookmark_jump_back().is_some());
        assert_relative_eq!(
            engine.camera.viewport_center(),
            Vector2::new(3000.0, 4000.0)
        );
        assert!(engine.bookmark_jump_back().is_some());
        assert_relative_eq!(engine.camera.viewport_center(), Vector2::new(100.0, 100.0));
    }

    #[test]
    fn document_bookmarks_serialization() {
        let mut engine = engine_w_viewport_center(Vector2::new(123.0, 456.0));
        let _ = engine.add_bookmark();
        assert!(
            engine
                .rename_bookmark_at(0, String::from("Chapter 1"))
                .is_some()
        );
        assert!(engine.rename_bookmark_at(1, String::new()).is_none());

        let serialized = serde_json::to_string(&engine.document).unwrap();
        let deserialized: Document = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized.bookmarks, engine.document.bookmarks);

        // documents from older versions without the bookmarks field deserialize to no bookmarks
        let deserialized: Document = serde_json::from_str("{}").unwrap();
        assert!(deserialized.bookmarks.is_empty());
    }
}
