// Modules
mod actions;
mod appsettings;
mod imp;

// Imports
use crate::{
    FileType, RnApp, RnCanvas, RnCanvasWrapper, RnMainHeader, RnOverlays, RnSidebar, config,
    dialogs, env,
};
use adw::{prelude::*, subclass::prelude::*};
use core::cell::{Ref, RefMut};
use gettextrs::gettext;
use gtk4::{Application, IconTheme, Widget, gdk, gio, glib, glib::clone};
use p2d::math::Vector2;
use rnote_compose::Color;
use rnote_engine::document::DocumentConfig;
use rnote_engine::engine::{EngineConfig, EngineConfigShared};
use rnote_engine::ext::GdkRGBAExt;
use rnote_engine::pens::PenMode;
use rnote_engine::pens::PenStyle;
use rnote_engine::pens::pensconfig::brushconfig::BrushStyle;
use rnote_engine::pens::pensconfig::shaperconfig::ShaperStyle;
use rnote_engine::{WidgetFlags, engine::EngineTask};
use std::path::Path;
use std::time::Duration;
use tracing::{debug, error};

glib::wrapper! {
    pub(crate) struct RnAppWindow(ObjectSubclass<imp::RnAppWindow>)
        @extends Widget, gtk4::Window, adw::Window, gtk4::ApplicationWindow, adw::ApplicationWindow,
        @implements gio::ActionGroup, gio::ActionMap, gtk4::Accessible, gtk4::Buildable,
                    gtk4::ConstraintTarget, gtk4::Native, gtk4::Root, gtk4::ShortcutManager;
}

impl RnAppWindow {
    /// Below this the canvas is not left at small angles, which GTK renders badly.
    pub(crate) const ROTATION_LEVEL_SNAP_MIN: f64 = 1.0;
    pub(crate) const ROTATION_LEVEL_SNAP_MAX: f64 = 30.0;
    pub(crate) const ROTATION_LEVEL_SNAP_DEFAULT: f64 = 3.0;
    pub(crate) const ZOOM_LOCK_THRESHOLD_MIN: f64 = 2.0;
    pub(crate) const ZOOM_LOCK_THRESHOLD_MAX: f64 = 100.0;
    pub(crate) const ZOOM_LOCK_THRESHOLD_DEFAULT: f64 = 20.0;

    const AUTOSAVE_INTERVAL_DEFAULT: u32 = 30;
    const PERIODIC_CONFIGSAVE_INTERVAL: u32 = 10;

    pub(crate) fn new(app: &Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    pub(crate) fn engine_config(&self) -> &EngineConfigShared {
        &self.imp().engine_config
    }

    pub(crate) fn document_config_preset_ref(&self) -> Ref<'_, DocumentConfig> {
        self.imp().document_config_preset.borrow()
    }

    pub(crate) fn document_config_preset_mut(&self) -> RefMut<'_, DocumentConfig> {
        self.imp().document_config_preset.borrow_mut()
    }

    #[allow(unused)]
    pub(crate) fn pen_sounds(&self) -> bool {
        self.property::<bool>("pen-sounds")
    }

    #[allow(unused)]
    pub(crate) fn set_pen_sounds(&self, pen_sounds: bool) {
        self.set_property("pen-sounds", pen_sounds.to_value());
    }

    #[allow(unused)]
    pub(crate) fn snap_positions(&self) -> bool {
        self.property::<bool>("snap-positions")
    }

    #[allow(unused)]
    pub(crate) fn set_snap_positions(&self, snap_positions: bool) {
        self.set_property("snap-positions", snap_positions.to_value());
    }

    #[allow(unused)]
    pub(crate) fn pen_style(&self) -> PenStyle {
        PenStyle::from_variant(&self.property::<glib::Variant>("pen-style")).unwrap()
    }

    #[allow(unused)]
    pub(crate) fn set_pen_style(&self, pen_style: PenStyle) {
        self.set_property("pen-style", pen_style.to_variant().to_value());
    }

    /// sets the pen style on the appwindow only if the penmode does
    /// not hold a lock
    pub(crate) fn set_pen_style_with_lock(&self, pen_style: PenStyle) {
        if let Some(canvas) = self.active_tab_canvas() {
            let current_penstyle = canvas.engine_ref().current_pen_style_w_override();
            let current_penmode = canvas.engine_ref().penholder.pen_mode_state().pen_mode();

            let locked = self.lock_pen_state(current_penmode);
            if current_penstyle != pen_style {
                if locked {
                    self.overlays().dispatch_toast_w_button_singleton(
                        &gettext("Tool Locked"),
                        &gettext("Unlock"),
                        clone!(
                            #[weak(rename_to=appwindow)]
                            self,
                            #[weak]
                            canvas,
                            move |_reload_toast| {
                                let current_penmode =
                                    canvas.engine_ref().penholder.pen_mode_state().pen_mode();
                                appwindow.set_lock_pen_state(current_penmode, false);
                                appwindow.refresh_ui();
                            }
                        ),
                        Some(Duration::from_secs(2)),
                        &canvas.imp().locked_tool_toast_singleton,
                    );
                    self.refresh_ui();
                } else {
                    self.set_pen_style(pen_style);
                }
            }
        }
    }

    #[allow(unused)]
    pub(crate) fn autosave(&self) -> bool {
        self.property::<bool>("autosave")
    }

    #[allow(unused)]
    pub(crate) fn set_autosave(&self, autosave: bool) {
        self.set_property("autosave", autosave.to_value());
    }

    #[allow(unused)]
    pub(crate) fn autosave_interval_secs(&self) -> u32 {
        self.property::<u32>("autosave-interval-secs")
    }

    #[allow(unused)]
    pub(crate) fn set_autosave_interval_secs(&self, autosave_interval_secs: u32) {
        self.set_property("autosave-interval-secs", autosave_interval_secs.to_value());
    }

    #[allow(unused)]
    pub(crate) fn righthanded(&self) -> bool {
        self.property::<bool>("righthanded")
    }

    #[allow(unused)]
    pub(crate) fn set_righthanded(&self, righthanded: bool) {
        self.set_property("righthanded", righthanded.to_value());
    }

    #[allow(unused)]
    pub(crate) fn block_pinch_zoom(&self) -> bool {
        self.property::<bool>("block-pinch-zoom")
    }

    #[allow(unused)]
    pub(crate) fn set_block_pinch_zoom(&self, block_pinch_zoom: bool) {
        self.set_property("block-pinch-zoom", block_pinch_zoom.to_value());
    }

    #[allow(unused)]
    pub(crate) fn canvas_rotation(&self) -> bool {
        self.property::<bool>("canvas-rotation")
    }

    pub(crate) fn free_panning(&self) -> bool {
        self.property::<bool>("free-panning")
    }

    #[allow(unused)]
    pub(crate) fn exclusive_zoom_rotation(&self) -> bool {
        self.property::<bool>("exclusive-zoom-rotation")
    }

    /// How far to pinch for a two-finger gesture to settle on zooming, in percent.
    pub(crate) fn zoom_lock_threshold(&self) -> f64 {
        self.property::<f64>("zoom-lock-threshold")
    }

    /// How close to level the rotation has to be to snap to level, in radians.
    pub(crate) fn rotation_level_snap_radians(&self) -> f64 {
        self.property::<f64>("rotation-level-snap").to_radians()
    }

    #[allow(unused)]
    pub(crate) fn respect_borders(&self) -> bool {
        self.property::<bool>("respect-borders")
    }

    #[allow(unused)]
    pub(crate) fn set_respect_borders(&self, respect_borders: bool) {
        self.set_property("respect-borders", respect_borders.to_value());
    }

    #[allow(unused)]
    pub(crate) fn touch_drawing(&self) -> bool {
        self.property::<bool>("touch-drawing")
    }

    #[allow(unused)]
    pub(crate) fn set_touch_drawing(&self, touch_drawing: bool) {
        self.set_property("touch-drawing", touch_drawing.to_value());
    }

    #[allow(unused)]
    pub(crate) fn focus_mode(&self) -> bool {
        self.property::<bool>("focus-mode")
    }

    #[allow(unused)]
    pub(crate) fn set_focus_mode(&self, focus_mode: bool) {
        self.set_property("focus-mode", focus_mode.to_value());
    }

    #[allow(unused)]
    pub(crate) fn devel_mode(&self) -> bool {
        self.property::<bool>("devel-mode")
    }

    #[allow(unused)]
    pub(crate) fn set_devel_mode(&self, devel_mode: bool) {
        self.set_property("devel-mode", devel_mode.to_value());
    }

    #[allow(unused)]
    pub(crate) fn visual_debug(&self) -> bool {
        self.property::<bool>("visual-debug")
    }

    #[allow(unused)]
    pub(crate) fn set_visual_debug(&self, visual_debug: bool) {
        self.set_property("visual-debug", visual_debug.to_value());
    }

    #[allow(unused)]
    pub(crate) fn save_in_progress(&self) -> bool {
        self.property::<bool>("save-in-progress")
    }

    #[allow(unused)]
    pub(crate) fn set_save_in_progress(&self, save_in_progress: bool) {
        self.set_property("save-in-progress", save_in_progress.to_value());
    }

    pub(crate) fn lock_pen_state(&self, pen_mode: PenMode) -> bool {
        match pen_mode {
            PenMode::Pen => self.property::<bool>("lock-pen"),
            PenMode::Eraser => self.property::<bool>("lock-eraser"),
        }
    }

    pub(crate) fn set_lock_pen_state(&self, pen_mode: PenMode, lock: bool) {
        match pen_mode {
            PenMode::Pen => self.set_property("lock-pen", lock.to_value()),
            PenMode::Eraser => self.set_property("lock-eraser", lock.to_value()),
        }
    }

    pub(crate) fn app(&self) -> RnApp {
        self.application().unwrap().downcast::<RnApp>().unwrap()
    }

    pub(crate) fn overview(&self) -> adw::TabOverview {
        self.imp().overview.get()
    }

    /// Whether the header bar is hidden because the window is fullscreen and that is set.
    fn header_hidden_in_fullscreen(&self) -> bool {
        self.is_fullscreen()
            && self
                .sidebar()
                .settings_panel()
                .general_hide_header_in_fullscreen_row()
                .is_active()
    }

    /// Hides the header bars, of the window and of the sidebar, and the tab bar while fullscreen when
    /// that is set, shows them otherwise and while the pointer brought them back at the top edge.
    pub(crate) fn update_header_visibility(&self) {
        let hide = self.header_hidden_in_fullscreen() && !self.imp().header_edge_revealed.get();
        self.imp().main_toolbar_view.set_reveal_top_bars(!hide);
        self.sidebar().toolbar_view().set_reveal_top_bars(!hide);
        self.imp().tabbar.set_visible(!hide);
    }

    /// Shows the header bar hidden in fullscreen while the pointer is at the top edge of the
    /// window, and hides it again once the pointer has moved on below it. On the touchscreen,
    /// a swipe down from the top edge shows it and a touch below it hides it again.
    fn setup_header_edge_reveal(&self) {
        /// How close to the top the pointer has to come to bring the header bar back.
        const EDGE: f64 = 2.0;
        /// How far below the header bar the pointer has to go for it to hide again.
        const MARGIN: f64 = 24.0;
        /// How close to the top a swipe has to start to bring the header bar back.
        const TOUCH_EDGE: f64 = 32.0;
        /// How far a swipe from the top has to go down to bring the header bar back.
        const TOUCH_SWIPE: f64 = 40.0;

        // Where the header bar, and the tab bar below it when that is shown, end.
        let header_bottom = |appwindow: &RnAppWindow| {
            let header = f64::from(appwindow.main_header().height()).max(40.0);
            let tabbar = appwindow.imp().tabbar.get();
            if !tabbar.is_mapped() {
                return header;
            }
            tabbar
                .compute_point(
                    appwindow,
                    &gtk4::graphene::Point::new(0.0, tabbar.height() as f32),
                )
                .map_or(header, |p| header.max(f64::from(p.y())))
        };

        // GTK repeats the last pointer position whenever the layout changes, e.g. every frame
        // while the header bar slides in. Only actual movement counts.
        let last_pointer_pos = std::rc::Rc::new(std::cell::Cell::new(None::<(f64, f64)>));
        let motion = gtk4::EventControllerMotion::new();
        motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
        motion.connect_motion(clone!(
            #[weak(rename_to=appwindow)]
            self,
            #[strong]
            last_pointer_pos,
            move |motion, x, y| {
                if last_pointer_pos.replace(Some((x, y))) == Some((x, y)) {
                    return;
                }
                // Touches are handled by the swipe below.
                let touch = motion
                    .current_event()
                    .is_some_and(|event| event.is_pointer_emulated())
                    || motion
                        .current_event_device()
                        .is_some_and(|device| device.source() == gdk::InputSource::Touchscreen);
                if touch || !appwindow.header_hidden_in_fullscreen() {
                    return;
                }
                let imp = appwindow.imp();
                let revealed = imp.header_edge_revealed.get();
                if !revealed && y <= EDGE {
                    imp.header_edge_revealed.set(true);
                } else if revealed
                    && y > header_bottom(&appwindow) + MARGIN
                    && !appwindow.header_menu_open()
                {
                    imp.header_edge_revealed.set(false);
                } else {
                    return;
                }
                appwindow.update_header_visibility();
            }
        ));
        self.add_controller(motion);

        let swipe = gtk4::GestureDrag::new();
        swipe.set_touch_only(true);
        swipe.set_propagation_phase(gtk4::PropagationPhase::Capture);
        swipe.connect_drag_begin(clone!(
            #[weak(rename_to=appwindow)]
            self,
            move |swipe, x, y| {
                let imp = appwindow.imp();
                // Only a swipe that starts on the canvas: a button that lies along the top edge,
                // e.g. in a side panel, has to keep getting its taps.
                let on_canvas = || {
                    appwindow
                        .pick(x, y, gtk4::PickFlags::DEFAULT)
                        .is_some_and(|widget| {
                            widget.is::<RnCanvas>()
                                || widget.ancestor(RnCanvas::static_type()).is_some()
                        })
                };
                if appwindow.header_hidden_in_fullscreen()
                    && !imp.header_edge_revealed.get()
                    && y <= TOUCH_EDGE
                    && on_canvas()
                {
                    // Taken right away, before the canvas takes it for panning, and followed in
                    // drag_update to see whether it is a swipe down.
                    swipe.set_state(gtk4::EventSequenceState::Claimed);
                    return;
                }
                if imp.header_edge_revealed.get()
                    && y > header_bottom(&appwindow) + MARGIN
                    && !appwindow.header_menu_open()
                {
                    imp.header_edge_revealed.set(false);
                    appwindow.update_header_visibility();
                }
                // Everything else is left to the canvas and the other widgets.
                swipe.set_state(gtk4::EventSequenceState::Denied);
            }
        ));
        swipe.connect_drag_update(clone!(
            #[weak(rename_to=appwindow)]
            self,
            move |_, _, dy| {
                if dy >= TOUCH_SWIPE && !appwindow.imp().header_edge_revealed.get() {
                    appwindow.imp().header_edge_revealed.set(true);
                    appwindow.update_header_visibility();
                }
            }
        ));
        self.add_controller(swipe);

        self.connect_fullscreened_notify(|appwindow| {
            appwindow.imp().header_edge_revealed.set(false);
            appwindow.update_header_visibility();
        });
    }

    /// Whether a menu of the window's or the sidebar's header bar is open.
    fn header_menu_open(&self) -> bool {
        menu_open(self.main_header().upcast_ref())
            || menu_open(self.sidebar().headerbar().upcast_ref())
    }

    pub(crate) fn main_header(&self) -> RnMainHeader {
        self.imp().main_header.get()
    }

    pub(crate) fn split_view(&self) -> adw::OverlaySplitView {
        self.imp().split_view.get()
    }

    pub(crate) fn sidebar(&self) -> RnSidebar {
        self.imp().sidebar.get()
    }

    pub(crate) fn overlays(&self) -> RnOverlays {
        self.imp().overlays.get()
    }

    pub(crate) fn bookmarks_panel(&self) -> crate::RnBookmarksPanel {
        self.imp().bookmarks_panel.get()
    }

    /// Give the keyboard focus to the canvas of the active tab once the current event is handled.
    ///
    /// The window-wide shortcuts (e.g. the bookmark ones) don't work reliably while
    /// another widget, like a button, holds the focus.
    pub(crate) fn focus_active_canvas(&self) {
        glib::idle_add_local_once(clone!(
            #[weak(rename_to=appwindow)]
            self,
            move || {
                if let Some(canvas) = appwindow.active_tab_canvas() {
                    canvas.grab_focus();
                }
            }
        ));
    }

    /// Show the bookmarks panel on the left (`true`) or right side of the canvas.
    pub(crate) fn set_bookmarks_panel_left(&self, left: bool) {
        let imp = self.imp();
        let revealer = imp.bookmarks_revealer.get();
        let separator = imp.bookmarks_separator.get();
        let revealer_box = imp.bookmarks_revealer_box.get();
        // Keep the toggle button on the same side as the panel.
        let header = self.main_header();
        let toggle = header.imp().bookmarks_toggle.get();
        let target_box = if left {
            header.imp().left_sidebar_reveal_toggle.parent()
        } else {
            header.imp().right_sidebar_reveal_toggle.parent()
        }
        .and_downcast::<gtk4::Box>();
        if let Some(target_box) = target_box
            && toggle.parent().as_ref() != Some(target_box.upcast_ref())
        {
            if let Some(old_box) = toggle.parent().and_downcast::<gtk4::Box>() {
                old_box.remove(&toggle);
            }
            if left {
                // Before the focus mode button, which is the last one.
                let focus_mode_button = target_box.last_child();
                target_box.append(&toggle);
                if let Some(focus_mode_button) = focus_mode_button {
                    target_box.reorder_child_after(&focus_mode_button, Some(&toggle));
                }
            } else {
                // Before the sidebar toggle.
                let sidebar_toggle = header.imp().right_sidebar_reveal_toggle.get();
                target_box.append(&toggle);
                target_box.reorder_child_after(&toggle, sidebar_toggle.prev_sibling().as_ref());
            }
        }

        if left {
            imp.canvas_box
                .reorder_child_after(&revealer, None::<&gtk4::Widget>);
            revealer.set_transition_type(gtk4::RevealerTransitionType::SlideRight);
            revealer_box.reorder_child_after(&separator, Some(&imp.bookmarks_panel.get()));
        } else {
            imp.canvas_box
                .reorder_child_after(&revealer, Some(&imp.overlays.get()));
            revealer.set_transition_type(gtk4::RevealerTransitionType::SlideLeft);
            revealer_box.reorder_child_after(&separator, None::<&gtk4::Widget>);
        }
    }

    /// Must be called after application is associated with the window else the init will panic
    pub(crate) fn init(&self, add_initial_tab: bool) {
        let imp = self.imp();

        imp.overlays.get().init(self);
        imp.sidebar.get().init(self);
        imp.bookmarks_panel.get().init(self);
        let side_row = imp
            .sidebar
            .get()
            .settings_panel()
            .general_bookmarks_panel_side_row();
        side_row.connect_selected_notify(clone!(
            #[weak(rename_to=appwindow)]
            self,
            move |row| appwindow.set_bookmarks_panel_left(row.selected() == 0)
        ));
        self.set_bookmarks_panel_left(side_row.selected() == 0);
        // Without this, the first focusable widget, e.g. a toast button, gets the focus on startup.
        self.connect_map(|appwindow| appwindow.focus_active_canvas());
        imp.main_header.get().init(self);
        self.setup_header_edge_reveal();

        // actions and settings AFTER widget inits
        self.setup_icon_theme();
        self.setup_actions();
        self.setup_action_accels();

        if !self.app().settings_schema_found() {
            // Display an error toast if settings schema could not be found
            self.overlays().dispatch_toast_error(&gettext(
                "Settings schema is not installed. App settings could not be loaded and won't be saved.",
            ));
        } else {
            if let Err(e) = self.setup_settings_binds() {
                error!("Failed to setup settings binds, Err: {e:?}");
            }
            if let Err(e) = self.setup_periodic_save() {
                error!("Failed to setup periodic save, Err: {e:?}");
            }
            if let Err(e) = self.load_settings() {
                error!("Failed to load initial settings, Err: {e:?}");
            }
        }

        // An initial tab (canvas).
        if add_initial_tab {
            self.add_initial_tab();
        }

        // Anything that needs to be done right before showing the appwindow

        self.refresh_ui();
    }

    fn setup_icon_theme(&self) {
        // add icon theme resource path because automatic lookup does not work in the devel build.
        let app_icon_theme =
            IconTheme::for_display(&<Self as gtk4::prelude::WidgetExt>::display(self));
        app_icon_theme.add_resource_path((String::from(config::APP_IDPATH) + "icons").as_str());
    }

    /// Called to close the window
    pub(crate) fn close_force(&self) {
        if self.app().settings_schema_found() {
            // Saving all state
            if let Err(e) = self.save_to_settings() {
                error!("Failed to save appwindow to settings, Err: {e:?}");
            }
        }

        // Closing the state tasks channel receiver for all tabs
        for tab in self
            .tabs_snapshot()
            .into_iter()
            .map(|p| p.child().downcast::<RnCanvasWrapper>().unwrap())
        {
            let canvas = tab.canvas();
            if let Err(err) = canvas.discard_draft() {
                error!(
                    "Discarding draft '{}' failed: {err}",
                    canvas.draft_file_name()
                )
            }
            let _ = canvas.engine_mut().set_active(false);
            canvas.engine_ref().engine_tasks_tx().send(EngineTask::Quit);
        }

        self.destroy();
    }

    // Returns true if the flags indicate that any loop that handles the flags should be quit. (usually an async event loop)
    pub(crate) fn handle_widget_flags(&self, widget_flags: WidgetFlags, canvas: &RnCanvas) {
        //debug!("handling widget flags: '{widget_flags:?}'");

        if widget_flags.redraw {
            canvas.queue_draw();
        }
        if widget_flags.resize {
            canvas.queue_resize();
        }
        if widget_flags.refresh_ui {
            self.refresh_ui();
        }
        if widget_flags.store_modified {
            canvas.set_unsaved_changes(true);
            canvas.set_empty(false);
            self.bookmarks_panel().previews_outdated();
        }
        if widget_flags.view_modified {
            canvas.queue_allocate();
        }
        if widget_flags.refresh_canvasmenu {
            let total_zoom = canvas.engine_ref().camera.total_zoom();
            let rotation = canvas.engine_ref().camera.rotation();

            if let Some(wrapper) = canvas
                .ancestor(RnCanvasWrapper::static_type())
                .and_downcast::<RnCanvasWrapper>()
            {
                wrapper.update_scrollbars_visible();
            }

            // The header shows the active tab, and flags also arrive for the other ones.
            if self.active_tab_canvas().as_ref() == Some(canvas) {
                self.main_header()
                    .canvasmenu()
                    .refresh_zoom_reset_label(total_zoom);

                self.main_header()
                    .canvasmenu()
                    .refresh_rotation_reset_label(rotation);
            }
        }
        if widget_flags.update_old_viewport {
            let viewport = canvas.engine_ref().camera.viewport();
            canvas.canvas_layout_manager().update_old_viewport(viewport);
        }
        if widget_flags.deselect_color_setters {
            self.overlays().colorpicker().deselect_setters();
        }
        if let Some(hide_undo) = widget_flags.hide_undo {
            self.overlays()
                .penpicker()
                .undo_button()
                .set_sensitive(!hide_undo);
        }
        if let Some(hide_redo) = widget_flags.hide_redo {
            self.overlays()
                .penpicker()
                .redo_button()
                .set_sensitive(!hide_redo);
        }
        if let Some(enable_text_input) = widget_flags.enable_text_input {
            canvas.enable_text_input(enable_text_input);
        }
        match widget_flags.axis_ticks_popup {
            // Shown once the pen lift that finished the coordinate system is handled: a popup
            // opened while the pen still holds the input can be dismissed right away
            Some(true) => {
                glib::idle_add_local_once(clone!(
                    #[weak(rename_to=appwindow)]
                    self,
                    #[weak]
                    canvas,
                    move || crate::axisticks::show_axis_ticks_popover(&appwindow, &canvas)
                ));
            }
            Some(false) => crate::axisticks::hide_axis_ticks_popover(canvas),
            None => {}
        }
    }

    /// Get the active (selected) tab page.
    pub(crate) fn active_tab_page(&self) -> Option<adw::TabPage> {
        self.imp().overlays.tabview().selected_page()
    }

    pub(crate) fn transfer_page(
        &self,
        page: &adw::TabPage,
        other_view: &adw::TabView,
        position: i32,
    ) {
        self.imp()
            .overlays
            .tabview()
            .transfer_page(page, other_view, position);
    }

    pub(crate) fn n_tabs_open(&self) -> usize {
        self.imp().overlays.tabview().pages().n_items() as usize
    }

    /// Returns a vector of all tabs of the current windows
    pub(crate) fn get_all_tabs(&self) -> Vec<RnCanvasWrapper> {
        let n_tabs = self.n_tabs_open();
        let mut tabs = Vec::with_capacity(n_tabs);

        for i in 0..n_tabs {
            let wrapper = self
                .imp()
                .overlays
                .tabview()
                .pages()
                .item(i as u32)
                .unwrap()
                .downcast::<adw::TabPage>()
                .unwrap()
                .child()
                .downcast::<crate::RnCanvasWrapper>()
                .unwrap();
            tabs.push(wrapper);
        }
        tabs
    }

    /// Get the active (selected) tab page child.
    pub(crate) fn active_tab_wrapper(&self) -> Option<RnCanvasWrapper> {
        self.active_tab_page()
            .map(|c| c.child().downcast::<RnCanvasWrapper>().unwrap())
    }

    /// Get the active (selected) tab page canvas.
    pub(crate) fn active_tab_canvas(&self) -> Option<RnCanvas> {
        self.active_tab_wrapper().map(|w| w.canvas())
    }

    /// adds the initial tab to the tabview
    fn add_initial_tab(&self) -> adw::TabPage {
        let wrapper = self.new_canvas_wrapper();
        self.append_wrapper_new_tab(&wrapper)
    }

    /// Creates a new canvas wrapper without attaching it as a tab.
    pub(crate) fn new_canvas_wrapper(&self) -> RnCanvasWrapper {
        let wrapper = RnCanvasWrapper::new();
        let widget_flags = wrapper
            .canvas()
            .engine_mut()
            .install_config(self.engine_config(), crate::env::pkg_data_dir().ok());
        wrapper.canvas().engine_mut().document.config = self.document_config_preset_ref().clone();
        self.handle_widget_flags(widget_flags, &wrapper.canvas());
        wrapper
    }

    /// Append the wrapper as a new tab and set it selected.
    pub(crate) fn append_wrapper_new_tab(&self, wrapper: &RnCanvasWrapper) -> adw::TabPage {
        // The tab page connections are handled in page_attached,
        // which is emitted when the page is added to the tabview.
        let page = self.overlays().tabview().append(wrapper);
        self.overlays().tabview().set_selected_page(&page);
        page
    }

    pub(crate) fn tabs_snapshot(&self) -> Vec<adw::TabPage> {
        self.overlays()
            .tabview()
            .pages()
            .snapshot()
            .into_iter()
            .map(|o| o.downcast::<adw::TabPage>().unwrap())
            .collect()
    }

    pub(crate) fn tabs_any_unsaved_changes(&self) -> bool {
        self.overlays()
            .tabview()
            .pages()
            .snapshot()
            .iter()
            .map(|o| {
                o.downcast_ref::<adw::TabPage>()
                    .unwrap()
                    .child()
                    .downcast_ref::<RnCanvasWrapper>()
                    .unwrap()
                    .canvas()
            })
            .any(|c| c.unsaved_changes())
    }

    pub(crate) fn tabs_any_saves_in_progress(&self) -> bool {
        self.overlays()
            .tabview()
            .pages()
            .snapshot()
            .iter()
            .map(|o| {
                o.downcast_ref::<adw::TabPage>()
                    .unwrap()
                    .child()
                    .downcast_ref::<RnCanvasWrapper>()
                    .unwrap()
                    .canvas()
            })
            .any(|c| c.save_in_progress())
    }

    pub(crate) fn tabs_query_file_opened(
        &self,
        input_file_path: impl AsRef<Path>,
    ) -> Option<adw::TabPage> {
        self.overlays()
            .tabview()
            .pages()
            .snapshot()
            .into_iter()
            .filter_map(|o| {
                let tab_page = o.downcast::<adw::TabPage>().unwrap();
                Some((
                    tab_page.clone(),
                    tab_page
                        .child()
                        .downcast_ref::<RnCanvasWrapper>()
                        .unwrap()
                        .canvas()
                        .output_file()?
                        .path()?,
                ))
            })
            .find(|(_, output_file_path)| {
                crate::utils::paths_abs_eq(output_file_path, input_file_path.as_ref())
                    .unwrap_or(false)
            })
            .map(|(found, _)| found)
    }

    /// Set all unselected tabs inactive.
    ///
    /// This clears the rendering and deinits the current pen of the engine in the tabs.
    ///
    /// To set a tab active again and reinit all necessary state, use `canvas.engine_mut().set_active(true)`.
    pub(crate) fn tabs_set_unselected_inactive(&self) {
        for inactive_page in self
            .overlays()
            .tabview()
            .pages()
            .snapshot()
            .into_iter()
            .map(|o| o.downcast::<adw::TabPage>().unwrap())
            .filter(|p| !p.is_selected())
        {
            let canvas = inactive_page
                .child()
                .downcast::<RnCanvasWrapper>()
                .unwrap()
                .canvas();
            // no need to handle the widget flags, since the tabs become inactive
            let _ = canvas.engine_mut().set_active(false);
        }
    }

    /// Request to close the given tab.
    ///
    /// This must then be followed up by close_tab_finish() with confirm = true to close the tab,
    /// or confirm = false to revert.
    pub(crate) fn close_tab_request(&self, tab_page: &adw::TabPage) {
        self.overlays().tabview().close_page(tab_page);
    }

    /// Complete a close_tab_request.
    ///
    /// Closes the given tab when confirm is true, else reverts so that close_tab_request() can be called again.
    pub(crate) fn close_tab_finish(&self, tab_page: &adw::TabPage, confirm: bool) {
        let canvas = tab_page
            .child()
            .downcast::<RnCanvasWrapper>()
            .unwrap()
            .canvas();
        if confirm && let Err(err) = canvas.discard_draft() {
            error!(
                "Discarding draft '{}' failed: {err}",
                canvas.draft_file_name()
            );
        }
        self.overlays()
            .tabview()
            .close_page_finish(tab_page, confirm);
    }

    pub(crate) fn refresh_titles(&self, canvas: &RnCanvas) {
        // Titles
        let title = canvas.doc_title_display();
        let subtitle = canvas.doc_folderpath_display();

        self.set_title(Some(
            &(title.clone() + " - " + config::APP_NAME_CAPITALIZED),
        ));

        self.main_header()
            .main_title_unsaved_indicator()
            .set_visible(canvas.unsaved_changes());
        if canvas.unsaved_changes() {
            self.main_header()
                .main_title()
                .add_css_class("unsaved_changes");
        } else {
            self.main_header()
                .main_title()
                .remove_css_class("unsaved_changes");
        }

        self.main_header().main_title().set_title(&title);
        self.main_header().main_title().set_subtitle(&subtitle);
    }

    /// Reopens the files that were open in tabs when the app was last closed.
    /// Files that no longer exist or are open in another window are skipped.
    pub(crate) async fn restore_last_session_tabs(&self) {
        let Some(settings) = self.app().app_settings() else {
            return;
        };
        let paths = settings.strv("last-session-tabs");
        let selected_index = settings.uint("last-session-selected-tab") as usize;
        let open_elsewhere = self
            .app()
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<RnAppWindow>().ok())
            .filter(|window| window != self)
            .flat_map(|window| window.get_all_tabs())
            .filter_map(|wrapper| wrapper.canvas().output_file()?.path())
            .collect::<Vec<_>>();
        let mut selected = None;
        for (i, path) in paths.iter().enumerate() {
            let file = gio::File::for_path(path.as_str());
            if !file.query_exists(None::<&gio::Cancellable>)
                || file.path().is_some_and(|path| open_elsewhere.contains(&path))
            {
                continue;
            }
            debug!("Reopening '{path}' from the last session");
            let wrapper = self.open_file_w_dialogs(file, None, true).await;
            if i == selected_index {
                selected = wrapper;
            }
        }
        if let Some(page) = selected.map(|wrapper| self.overlays().tabview().page(&wrapper)) {
            self.overlays().tabview().set_selected_page(&page);
        }
    }

    /// Open the file, with import dialogs when appropriate.
    ///
    /// When the file is a rnote save file, `rnote_file_new_tab` determines if a new tab is opened,
    /// or if it loads and overwrites the content of the current active one.
    ///
    /// When import was successful, returns `Some(RnCanvasWrapper)` to which the file was imported to.
    /// If failed returns `None`.
    pub(crate) async fn open_file_w_dialogs(
        &self,
        input_file: gio::File,
        target_pos: Option<Vector2>,
        rnote_file_new_tab: bool,
    ) -> Option<RnCanvasWrapper> {
        self.overlays().progressbar_start_pulsing();
        match self
            .try_open_file(input_file, target_pos, rnote_file_new_tab)
            .await
        {
            Ok(Some(wrapper)) => {
                self.overlays().progressbar_finish();
                Some(wrapper)
            }
            Ok(None) => {
                self.overlays().progressbar_abort();
                None
            }
            Err(err) => {
                error!("Opening file with dialogs failed, Err: {err:?}");
                self.overlays()
                    .dispatch_toast_error(&gettext("Opening file failed"));
                self.overlays().progressbar_abort();
                None
            }
        }
    }

    /// Internal method for opening/importing content from a file with a supported content type.
    ///
    /// Returns Ok(Some) if file was imported, Ok(None) if not, Err if the import failed.
    async fn try_open_file(
        &self,
        input_file: gio::File,
        target_pos: Option<Vector2>,
        rnote_file_new_tab: bool,
    ) -> anyhow::Result<Option<RnCanvasWrapper>> {
        let file_imported = match FileType::lookup_file_type(&input_file) {
            FileType::RnoteFile => {
                let input_file_path = input_file.path().ok_or_else(|| {
                    anyhow::anyhow!("Could not open file '{input_file:?}', file path is None.")
                })?;

                // we grab focus
                self.present();
                // If the file is already opened in a tab, simply switch to it
                if let Some(page) = self.tabs_query_file_opened(input_file_path) {
                    self.overlays().tabview().set_selected_page(&page);
                    None
                } else {
                    let (rnote_file_new_tab, wrapper) =
                        match (rnote_file_new_tab, self.active_tab_wrapper()) {
                            (true, None) => (true, self.new_canvas_wrapper()),
                            // Create a new tab when the existing is already used
                            (true, Some(active_wrapper))
                                if !active_wrapper.canvas().empty()
                                    || active_wrapper.canvas().output_file().is_some() =>
                            {
                                (true, self.new_canvas_wrapper())
                            }
                            // Reuse the existing empty tab otherwise
                            (true, Some(active_wrapper)) => (false, active_wrapper),
                            (false, None) => (true, self.new_canvas_wrapper()),
                            (false, Some(active_wrapper)) => (false, active_wrapper),
                        };

                    let pristine = |wrapper: &RnCanvasWrapper| {
                        wrapper.canvas().empty() && !wrapper.canvas().unsaved_changes()
                    };
                    let was_pristine = pristine(&wrapper);

                    let (bytes, _) = input_file.load_bytes_future().await?;
                    let engine_snapshot =
                        rnote_engine::engine::EngineSnapshot::load_from_rnote_bytes(bytes.to_vec())
                            .await?;
                    // Reading a large file takes a while. What was drawn on the empty tab in the
                    // meantime is kept, and the file opens in a tab of its own.
                    let (rnote_file_new_tab, wrapper) =
                        if !rnote_file_new_tab && was_pristine && !pristine(&wrapper) {
                            (true, self.new_canvas_wrapper())
                        } else {
                            (rnote_file_new_tab, wrapper)
                        };
                    let widget_flags = wrapper
                        .canvas()
                        .load_in_snapshot(engine_snapshot, input_file.path());
                    if rnote_file_new_tab {
                        self.append_wrapper_new_tab(&wrapper);
                    }
                    self.handle_widget_flags(widget_flags, &wrapper.canvas());
                    Some(wrapper)
                }
            }
            FileType::VectorImageFile => {
                let wrapper = self
                    .active_tab_wrapper()
                    .ok_or_else(|| anyhow::anyhow!("No active tab to import into"))?;
                let (bytes, _) = input_file.load_bytes_future().await?;
                wrapper
                    .canvas()
                    .load_in_vectorimage_bytes(bytes.to_vec(), target_pos, self.respect_borders())
                    .await?;
                Some(wrapper)
            }
            FileType::BitmapImageFile => {
                let wrapper = self
                    .active_tab_wrapper()
                    .ok_or_else(|| anyhow::anyhow!("No active tab to import into"))?;
                let (bytes, _) = input_file.load_bytes_future().await?;
                wrapper
                    .canvas()
                    .load_in_bitmapimage_bytes(bytes.to_vec(), target_pos, self.respect_borders())
                    .await?;
                Some(wrapper)
            }
            FileType::XoppFile => {
                // a new tab for xopp file import
                let wrapper = self.new_canvas_wrapper();
                let file_imported = dialogs::import::dialog_import_xopp_w_prefs(
                    self,
                    &wrapper.canvas(),
                    input_file,
                )
                .await?;
                if file_imported {
                    self.append_wrapper_new_tab(&wrapper);
                    Some(wrapper)
                } else {
                    None
                }
            }
            FileType::PdfFile => {
                let wrapper = self
                    .active_tab_wrapper()
                    .ok_or_else(|| anyhow::anyhow!("No active tab to import into"))?;
                let file_imported = dialogs::import::dialog_import_pdf_w_prefs(
                    self,
                    &wrapper.canvas(),
                    input_file,
                    target_pos,
                )
                .await?;
                if file_imported { Some(wrapper) } else { None }
            }
            FileType::PlaintextFile => {
                let wrapper = self
                    .active_tab_wrapper()
                    .ok_or_else(|| anyhow::anyhow!("No active tab to import into"))?;
                let (bytes, _) = input_file.load_bytes_future().await?;
                wrapper
                    .canvas()
                    .load_in_text(String::from_utf8(bytes.to_vec())?, target_pos)?;
                Some(wrapper)
            }
            FileType::Folder => {
                if let Some(dir) = input_file.path() {
                    self.sidebar()
                        .workspacebrowser()
                        .workspacesbar()
                        .set_selected_workspace_dir(dir);
                }
                None
            }
            FileType::Unsupported => {
                return Err(anyhow::anyhow!("Tried to open unsupported file type"));
            }
        };

        Ok(file_imported)
    }

    /// Refresh the UI from the global state and from the current active tab page.
    pub(crate) fn refresh_ui(&self) {
        let canvas = self.active_tab_canvas();

        self.overlays().penssidebar().brush_page().refresh_ui(self);
        self.overlays().penssidebar().shaper_page().refresh_ui(self);
        self.overlays()
            .penssidebar()
            .typewriter_page()
            .refresh_ui(self);
        self.overlays().penssidebar().eraser_page().refresh_ui(self);
        self.overlays()
            .penssidebar()
            .selector_page()
            .refresh_ui(self);
        self.overlays().penssidebar().tools_page().refresh_ui(self);
        self.sidebar().settings_panel().refresh_ui(self);
        self.bookmarks_panel().refresh();

        if let Some(canvas) = canvas {
            self.refresh_titles(&canvas);

            // Avoids already borrowed
            let pen_style = canvas.engine_ref().current_pen_style_w_override();
            let pen_sounds = canvas.engine_ref().pen_sounds();
            let snap_positions = self.engine_config().read().snap_positions;
            let total_zoom = canvas.engine_ref().camera.total_zoom();
            let rotation = canvas.engine_ref().camera.rotation();
            let can_undo = canvas.engine_ref().can_undo();
            let can_redo = canvas.engine_ref().can_redo();
            let visual_debug = self.engine_config().read().visual_debug;

            self.overlays()
                .penpicker()
                .undo_button()
                .set_sensitive(can_undo);
            self.overlays()
                .penpicker()
                .redo_button()
                .set_sensitive(can_redo);
            self.main_header()
                .canvasmenu()
                .refresh_zoom_reset_label(total_zoom);
            self.main_header()
                .canvasmenu()
                .refresh_rotation_reset_label(rotation);
            self.set_pen_style(pen_style);
            self.set_pen_sounds(pen_sounds);
            self.set_snap_positions(snap_positions);
            self.set_visual_debug(visual_debug);

            // Current pen
            match pen_style {
                PenStyle::Brush => {
                    self.overlays().penpicker().brush_toggle().set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("brush_page");

                    let style = self.engine_config().read().pens_config.brush_config.style;
                    match style {
                        BrushStyle::Marker => {
                            let stroke_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .brush_config
                                .marker_options
                                .stroke_color
                                .unwrap_or(Color::TRANSPARENT);
                            let fill_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .brush_config
                                .marker_options
                                .fill_color
                                .unwrap_or(Color::TRANSPARENT);
                            self.overlays()
                                .colorpicker()
                                .set_stroke_color(gdk::RGBA::from_compose_color(stroke_color));
                            self.overlays()
                                .colorpicker()
                                .set_fill_color(gdk::RGBA::from_compose_color(fill_color));
                        }
                        BrushStyle::Solid => {
                            let stroke_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .brush_config
                                .solid_options
                                .stroke_color
                                .unwrap_or(Color::TRANSPARENT);
                            let fill_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .brush_config
                                .solid_options
                                .fill_color
                                .unwrap_or(Color::TRANSPARENT);
                            self.overlays()
                                .colorpicker()
                                .set_stroke_color(gdk::RGBA::from_compose_color(stroke_color));
                            self.overlays()
                                .colorpicker()
                                .set_fill_color(gdk::RGBA::from_compose_color(fill_color));
                        }
                        BrushStyle::Textured => {
                            let stroke_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .brush_config
                                .textured_options
                                .stroke_color
                                .unwrap_or(Color::TRANSPARENT);
                            self.overlays()
                                .colorpicker()
                                .set_stroke_color(gdk::RGBA::from_compose_color(stroke_color));
                        }
                    }
                }
                PenStyle::Shaper => {
                    self.overlays().penpicker().shaper_toggle().set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("shaper_page");

                    let style = self.engine_config().read().pens_config.shaper_config.style;
                    match style {
                        ShaperStyle::Smooth => {
                            let stroke_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .shaper_config
                                .smooth_options
                                .stroke_color
                                .unwrap_or(Color::TRANSPARENT);
                            let fill_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .shaper_config
                                .smooth_options
                                .fill_color
                                .unwrap_or(Color::TRANSPARENT);
                            self.overlays()
                                .colorpicker()
                                .set_stroke_color(gdk::RGBA::from_compose_color(stroke_color));
                            self.overlays()
                                .colorpicker()
                                .set_fill_color(gdk::RGBA::from_compose_color(fill_color));
                        }
                        ShaperStyle::Rough => {
                            let stroke_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .shaper_config
                                .rough_options
                                .stroke_color
                                .unwrap_or(Color::TRANSPARENT);
                            let fill_color = self
                                .engine_config()
                                .read()
                                .pens_config
                                .shaper_config
                                .rough_options
                                .fill_color
                                .unwrap_or(Color::TRANSPARENT);
                            self.overlays()
                                .colorpicker()
                                .set_stroke_color(gdk::RGBA::from_compose_color(stroke_color));
                            self.overlays()
                                .colorpicker()
                                .set_fill_color(gdk::RGBA::from_compose_color(fill_color));
                        }
                    }
                }
                PenStyle::Typewriter => {
                    self.overlays()
                        .penpicker()
                        .typewriter_toggle()
                        .set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("typewriter_page");

                    let text_color = self
                        .engine_config()
                        .read()
                        .pens_config
                        .typewriter_config
                        .text_style
                        .color;
                    self.overlays()
                        .colorpicker()
                        .set_stroke_color(gdk::RGBA::from_compose_color(text_color));
                }
                PenStyle::Eraser => {
                    self.overlays().penpicker().eraser_toggle().set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("eraser_page");
                }
                PenStyle::Selector => {
                    self.overlays()
                        .penpicker()
                        .selector_toggle()
                        .set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("selector_page");
                }
                PenStyle::Tools => {
                    self.overlays().penpicker().tools_toggle().set_active(true);
                    self.overlays()
                        .penssidebar()
                        .sidebar_stack()
                        .set_visible_child_name("tools_page");
                }
            }
        }
    }

    pub(crate) fn load_global_config_from_settings(
        &self,
        settings: &gio::Settings,
    ) -> anyhow::Result<()> {
        {
            // load engine config
            let engine_config_str = settings.string("engine-config");

            if engine_config_str.is_empty() {
                // On first app startup the engine config is empty, so we don't log an error
                debug!("Did not load `engine-config` from settings, was empty");
            } else {
                let engine_config = serde_json::from_str::<EngineConfig>(&engine_config_str)?;
                self.engine_config().load_values(engine_config);
            }
        }

        {
            // load document config preset
            let document_config_preset_str = settings.string("document-config-preset");

            if document_config_preset_str.is_empty() {
                // On first app startup the document config preset is empty, so we don't log an error
                debug!("Did not load `document-config-preset` from settings, was empty");
            } else {
                let document_config_preset =
                    serde_json::from_str::<DocumentConfig>(&document_config_preset_str)?;
                self.imp()
                    .document_config_preset
                    .replace(document_config_preset);
            }
        }

        if let Some(canvas) = self.active_tab_canvas() {
            let widget_flags = canvas
                .engine_mut()
                .install_config(self.engine_config(), env::pkg_data_dir().ok());
            self.handle_widget_flags(widget_flags, &canvas);
        }
        Ok(())
    }

    pub(crate) fn save_global_config_to_settings(
        &self,
        settings: &gio::Settings,
    ) -> anyhow::Result<()> {
        let engine_config_str = serde_json::to_string(self.engine_config())?;
        settings.set_string("engine-config", engine_config_str.as_str())?;
        let document_config_preset_str =
            serde_json::to_string(&*self.document_config_preset_ref())?;
        settings.set_string(
            "document-config-preset",
            document_config_preset_str.as_str(),
        )?;
        Ok(())
    }

    /// exports and writes the engine config as json into the file.
    /// Only for debugging!
    pub(crate) async fn export_engine_config(&self, file: &gio::File) -> anyhow::Result<()> {
        let config_serialized = serde_json::to_string_pretty(self.engine_config())?;

        crate::utils::create_replace_file_future(config_serialized.into_bytes(), file).await?;

        if let Some(canvas) = self.active_tab_canvas() {
            canvas.set_last_export_dir(file.parent());
        }

        Ok(())
    }
}

/// Whether a menu of a menu button in `widget` or below it is open.
fn menu_open(widget: &gtk4::Widget) -> bool {
    if widget
        .downcast_ref::<gtk4::MenuButton>()
        .is_some_and(|button| button.is_active())
    {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if menu_open(&c) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}
