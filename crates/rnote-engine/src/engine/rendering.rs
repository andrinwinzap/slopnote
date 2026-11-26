// Imports
use crate::Image;
use crate::{Engine, WidgetFlags};
use p2d::bounding_volume::Aabb;
use p2d::math::Vector2;
use piet::RenderContext;
use rnote_compose::color;
use tracing::error;

impl Engine {
    /// Update the background rendering for the current viewport.
    ///
    /// If the background pattern or zoom has changed, the background pattern needs to be regenerated first.
    pub fn update_background_rendering_current_viewport(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();

        #[cfg(feature = "ui")]
        {
            use crate::ext::GrapheneRectExt;
            use gtk4::{graphene, gsk, prelude::*};
            use rnote_compose::SplitOrder;
            use rnote_compose::ext::AabbExt;

            let viewport = self.camera.viewport();
            let mut rendernodes: Vec<gsk::RenderNode> = vec![];

            if let Some(image) = &self.background_tile_image {
                // Only create the texture once per tile image, it is expensive
                let new_texture = match &self.background_tile_texture {
                    Some(texture) => texture.clone(),
                    None => match image.to_memtexture() {
                        Ok(texture) => {
                            self.background_tile_texture = Some(texture.clone());
                            texture
                        }
                        Err(e) => {
                            error!(
                                "Failed to generate memory-texture of background tile image, Err: {e:?}"
                            );
                            return widget_flags;
                        }
                    },
                };

                for split_bounds in viewport.split_extended_origin_aligned(
                    self.document.config.background.tile_size(),
                    SplitOrder::default(),
                ) {
                    rendernodes.push(
                        gsk::TextureNode::new(
                            &new_texture,
                            &graphene::Rect::from_p2d_aabb(split_bounds),
                        )
                        .upcast(),
                    );
                }
            }

            self.background_rendernodes = rendernodes;
        }

        #[cfg(feature = "ui")]
        {
            use crate::ext::GrapheneRectExt;
            use gtk4::{graphene, gsk, prelude::*};

            let total_zoom = self.camera.total_zoom();

            if let Some(image) = &self.origin_indicator_image {
                // Only create the texture once, it is expensive
                let new_texture = match image.to_memtexture() {
                    Ok(t) => t,
                    Err(e) => {
                        error!(
                            "Failed to generate memory-texture of origin indicator image, Err: {e:?}"
                        );
                        return widget_flags;
                    }
                };

                self.origin_indicator_rendernode = Some(
                    gsk::TextureNode::new(
                        &new_texture,
                        &graphene::Rect::from_p2d_aabb(
                            origin_indicator_bounds().scaled(Vector2::splat(1.0 / total_zoom)),
                        ),
                    )
                    .upcast(),
                );
            }
        }

        #[cfg(feature = "ui")]
        {
            use crate::ext::GrapheneRectExt;
            use gtk4::{graphene, gsk, prelude::*};
            use rnote_compose::ext::AabbExt;

            let total_zoom = self.camera.total_zoom();
            let mut rendernodes: Vec<gsk::RenderNode> = vec![];

            // This runs on every change of the view, so the texture is only made for an indicator
            // that is shown.
            if let Some((image, bookmark)) = self.bookmark_indicator_image.as_ref().zip(
                self.highlighted_bookmark
                    .and_then(|i| self.document.bookmarks.get(i)),
            ) {
                match image.to_memtexture() {
                    Ok(texture) => rendernodes.push(
                        gsk::TextureNode::new(
                            &texture,
                            &graphene::Rect::from_p2d_aabb(
                                bookmark_indicator_bounds()
                                    .scaled(Vector2::splat(1.0 / total_zoom))
                                    .translate(bookmark.pos),
                            ),
                        )
                        .upcast(),
                    ),
                    Err(e) => error!(
                        "Failed to generate memory-texture of bookmark indicator image, Err: {e:?}"
                    ),
                }
            }

            self.bookmark_indicator_rendernodes = rendernodes;
        }

        widget_flags.redraw = true;
        widget_flags
    }

    /// Update the content rendering for the current viewport.
    pub fn update_content_rendering_current_viewport(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        self.store.regenerate_rendering_in_viewport_threaded(
            self.engine_tasks_tx(),
            false,
            self.camera.viewport(),
            self.camera.image_scale(),
        );
        widget_flags.redraw = true;
        widget_flags
    }

    /// Update the content and background rendering for the current viewport.
    ///
    /// If the background pattern or zoom has changed, the background pattern needs to be regenerated first.
    pub fn update_rendering_current_viewport(&mut self) -> WidgetFlags {
        self.update_background_rendering_current_viewport()
            | self.update_content_rendering_current_viewport()
    }

    /// Clear the rendering of the entire engine (e.g. when it becomes off-screen).
    pub fn clear_rendering(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        self.store.clear_rendering();
        self.background_tile_image.take();
        self.origin_indicator_image.take();
        self.bookmark_indicator_image.take();
        #[cfg(feature = "ui")]
        {
            self.background_tile_texture.take();
            self.background_rendernodes.clear();
            self.origin_indicator_rendernode.take();
            self.bookmark_indicator_rendernodes.clear();
        }
        widget_flags.redraw = true;
        widget_flags
    }

    /// Regenerate the background tile image, origin indicator and updates the background rendering.
    pub fn background_rendering_regenerate(&mut self) -> WidgetFlags {
        let mut widget_flags = WidgetFlags::default();
        let image_scale = self.camera.image_scale();
        let scale_factor = self.camera.scale_factor();

        match self.document.config.background.gen_tile_image(image_scale) {
            Ok(image) => {
                self.background_tile_image = Some(image);
                #[cfg(feature = "ui")]
                {
                    self.background_tile_texture = None;
                }
            }
            Err(e) => {
                error!("Regenerating background tile image failed, Err: {e:?}");
                return widget_flags;
            }
        }

        match gen_origin_indicator_image(scale_factor) {
            Ok(image) => {
                self.origin_indicator_image = Some(image);
            }
            Err(e) => {
                error!("Regenerating origin indicator image failed, Err: {e:?}");
                widget_flags.redraw = true;
                return widget_flags;
            }
        }

        match gen_bookmark_indicator_image(scale_factor) {
            Ok(image) => {
                self.bookmark_indicator_image = Some(image);
            }
            Err(e) => {
                error!("Regenerating bookmark indicator image failed, Err: {e:?}");
                widget_flags.redraw = true;
                return widget_flags;
            }
        }

        widget_flags |= self.update_background_rendering_current_viewport();
        widget_flags.redraw = true;
        widget_flags
    }

    /// Draws the entire engine (doc, pens, strokes, selection, ..) to a GTK snapshot.
    #[cfg(feature = "ui")]
    /// `surface_bounds` are the bounds of the canvas itself, `visible_bounds` the area that is
    /// visible on screen, both in surface coordinates. In the bounded layouts the canvas is only as
    /// large as the document, so the visible area extends past it once the document is zoomed out
    /// far enough to fit on screen.
    pub fn draw_to_gtk_snapshot(
        &self,
        snapshot: &gtk4::Snapshot,
        surface_bounds: p2d::bounding_volume::Aabb,
        visible_bounds: p2d::bounding_volume::Aabb,
    ) -> anyhow::Result<()> {
        use crate::engine::visual_debug;
        use crate::engine_view;
        use crate::{drawable::DrawableOnDoc, ext::GrapheneRectExt};
        use gtk4::{graphene, prelude::*};

        let doc_bounds = self.document.bounds();
        let viewport = self.camera.viewport();
        let camera_transform = self.camera.transform_for_gtk_snapshot();

        snapshot.save();
        snapshot.transform(Some(&camera_transform));

        self.draw_document_shadow_to_gtk_snapshot(snapshot);

        let (non_highlighter_keys, highlighter_keys) = self
            .store
            .stroke_keys_as_rendered_intersecting_bounds_partitioned(viewport);

        // push clip
        snapshot.push_clip(&graphene::Rect::from_p2d_aabb(doc_bounds));

        // push blend mode for each highlighter stroke
        for _ in highlighter_keys.iter() {
            snapshot.push_blend(gtk4::gsk::BlendMode::Multiply);
        }

        self.draw_background_to_gtk_snapshot(snapshot)?;
        self.draw_format_borders_to_gtk_snapshot(snapshot)?;

        // bottom image in blend (regular content)
        for &key in non_highlighter_keys.iter() {
            self.store.draw_stroke_key_to_gtk_snapshot(snapshot, key);
        }

        // top image in blend (highlighter layer)
        for &key in highlighter_keys.iter() {
            // pop blend bottom image
            snapshot.pop();

            self.store.draw_stroke_key_to_gtk_snapshot(snapshot, key);

            // pop blend top image
            snapshot.pop();
        }

        // pop clip
        snapshot.pop();

        self.draw_origin_indicator_to_gtk_snapshot(snapshot)?;
        self.draw_bookmark_indicators_to_gtk_snapshot(snapshot)?;

        snapshot.restore();
        /*
               let cairo_cx = snapshot.append_cairo(&graphene::Rect::from_p2d_aabb(surface_bounds));
               let mut piet_cx = piet_cairo::CairoRenderContext::new(&cairo_cx);
               piet_cx.transform(self.camera.transform().to_kurbo());
               self.store.draw_strokes_immediate(
                   &mut piet_cx,
                   doc_bounds,
                   viewport,
                   self.camera.image_scale(),
               );
        */
        // The ruler is drawn here instead of with the pens, because the pens are clamped to the
        // camera viewport, which in the bounded layouts is only as large as the document - the
        // ruler would be cut off outside the page.
        self.draw_ruler_to_gtk_snapshot(snapshot, visible_bounds)?;

        self.penholder
            .draw_on_doc_to_gtk_snapshot(snapshot, &engine_view!(self))?;

        if self.config.read().visual_debug {
            snapshot.save();
            snapshot.transform(Some(&camera_transform));
            visual_debug::draw_stroke_debug_to_gtk_snapshot(snapshot, self, surface_bounds)?;
            snapshot.restore();

            visual_debug::draw_statistics_to_gtk_snapshot(snapshot, self, surface_bounds)?;
        }

        Ok(())
    }

    /// Draws the ruler over `visible_bounds`, in surface coordinates.
    ///
    /// The ruler stays put on screen when the view pans or zooms. While it is moved or turned it is
    /// drawn as it is, and once it holds still its image is kept: an image that stays the same is
    /// uploaded only once, while drawing it anew for every frame made writing next to the ruler
    /// lag.
    #[cfg(feature = "ui")]
    fn draw_ruler_to_gtk_snapshot(
        &self,
        snapshot: &gtk4::Snapshot,
        visible_bounds: p2d::bounding_volume::Aabb,
    ) -> anyhow::Result<()> {
        use crate::ext::GrapheneRectExt;
        use crate::pens::pensconfig::rulerconfig::{RulerConfig, RulerView};
        use gtk4::{graphene, prelude::*};
        use rnote_compose::ext::DAffine2Ext;

        let config = self.config.read();
        let ruler = &config.pens_config.brush_config.ruler_config;
        if !ruler.visible {
            self.ruler_texture.replace(None);
            return Ok(());
        }
        let scale = self.camera.scale_factor();
        let background = self.document.config.background.color;
        let origin = self.camera.surface_origin();
        let key = vec![
            ruler.angle,
            ruler.anchor.x,
            ruler.anchor.y,
            ruler.dial_pos.x,
            ruler.dial_pos.y,
            f64::from(u8::from(ruler.show_dial)),
            ruler.body_half_width,
            ruler.tick_spacing,
            ruler.body_opacity,
            origin.x,
            origin.y,
            self.camera.rotation(),
            visible_bounds.mins.x,
            visible_bounds.mins.y,
            visible_bounds.maxs.x,
            visible_bounds.maxs.y,
            f64::from(u8::from(RulerConfig::dark_mode_for_background(&background))),
            scale,
        ];
        let rect = graphene::Rect::from_p2d_aabb(visible_bounds);
        let draw = |cairo_cx: &gtk4::cairo::Context| -> anyhow::Result<()> {
            let mut piet_cx = piet_cairo::CairoRenderContext::new(cairo_cx);
            piet::RenderContext::transform(&mut piet_cx, self.camera.transform().to_kurbo());
            crate::pens::ruler::draw_ruler_on_doc(
                &mut piet_cx,
                ruler,
                self.camera
                    .transform()
                    .inverse()
                    .transform_aabb(visible_bounds),
                RulerView::from_camera(&self.camera),
                &background,
            )?;
            piet::RenderContext::finish(&mut piet_cx).map_err(|e| anyhow::anyhow!("{e:?}"))
        };

        let mut cache = self.ruler_texture.borrow_mut();
        let held_still = cache
            .as_ref()
            .is_some_and(|(cached_key, _)| *cached_key == key);
        if !held_still {
            // Moving: drawn directly, and its image is made once it holds still.
            *cache = Some((key, None));
            let cairo_cx = snapshot.append_cairo(&rect);
            return draw(&cairo_cx);
        }
        let Some((_, texture)) = cache.as_mut() else {
            return Ok(());
        };
        if texture.is_none() {
            let extents = visible_bounds.extents() * scale;
            let (width, height) = (extents.x.ceil() as i32, extents.y.ceil() as i32);
            if width <= 0 || height <= 0 {
                return Ok(());
            }
            let mut surface =
                gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, width, height)?;
            {
                let cairo_cx = gtk4::cairo::Context::new(&surface)?;
                cairo_cx.scale(scale, scale);
                cairo_cx.translate(-visible_bounds.mins.x, -visible_bounds.mins.y);
                draw(&cairo_cx)?;
            }
            surface.flush();
            let stride = surface.stride() as usize;
            let data = gtk4::glib::Bytes::from(&*surface.data()?);
            *texture = Some(gtk4::gdk::MemoryTexture::new(
                width,
                height,
                gtk4::gdk::MemoryFormat::B8g8r8a8Premultiplied,
                &data,
                stride,
            ));
        }
        if let Some(texture) = texture.as_ref() {
            snapshot.append_texture(texture, &rect);
        }
        Ok(())
    }

    #[cfg(feature = "ui")]
    fn draw_document_shadow_to_gtk_snapshot(&self, snapshot: &gtk4::Snapshot) {
        use crate::Document;
        use crate::ext::{GdkRGBAExt, GrapheneRectExt};
        use gtk4::{gdk, graphene, gsk, prelude::*};

        let shadow_width = Document::SHADOW_WIDTH;
        let shadow_offset = Document::SHADOW_OFFSET;
        let doc_bounds = self.document.bounds();

        let corner_radius =
            graphene::Size::new(shadow_width as f32 * 0.25, shadow_width as f32 * 0.25);

        let rounded_rect = gsk::RoundedRect::new(
            graphene::Rect::from_p2d_aabb(doc_bounds),
            corner_radius,
            corner_radius,
            corner_radius,
            corner_radius,
        );

        snapshot.append_outset_shadow(
            &rounded_rect,
            &gdk::RGBA::from_compose_color(Document::SHADOW_COLOR),
            shadow_offset[0] as f32,
            shadow_offset[1] as f32,
            0.0,
            (shadow_width) as f32,
        );
    }

    #[cfg(feature = "ui")]
    fn draw_background_to_gtk_snapshot(&self, snapshot: &gtk4::Snapshot) -> anyhow::Result<()> {
        use crate::ext::{GdkRGBAExt, GrapheneRectExt};
        use gtk4::{gdk, graphene, gsk, prelude::*};

        let doc_bounds = self.document.bounds();

        snapshot.push_clip(&graphene::Rect::from_p2d_aabb(doc_bounds));

        // Fill with background color just in case there is any space left between the tiles
        snapshot.append_node(
            gsk::ColorNode::new(
                &gdk::RGBA::from_compose_color(self.document.config.background.color),
                //&gdk::RGBA::RED,
                &graphene::Rect::from_p2d_aabb(doc_bounds),
            )
            .upcast(),
        );

        for r in self.background_rendernodes.iter() {
            snapshot.append_node(r);
        }

        snapshot.pop();
        Ok(())
    }

    #[cfg(feature = "ui")]
    fn draw_format_borders_to_gtk_snapshot(&self, snapshot: &gtk4::Snapshot) -> anyhow::Result<()> {
        use crate::ext::{GdkRGBAExt, GrapheneRectExt};
        use gtk4::{gdk, graphene, gsk, prelude::*};
        use p2d::bounding_volume::BoundingVolume;
        use rnote_compose::SplitOrder;
        use rnote_compose::ext::AabbExt;

        if self.document.config.format.show_borders {
            let total_zoom = self.camera.total_zoom();
            let border_width = 1.0 / total_zoom;
            let viewport = self.camera.viewport();
            let doc_bounds = self.document.bounds();

            snapshot.push_clip(&graphene::Rect::from_p2d_aabb(doc_bounds.loosened(2.0)));

            for page_bounds in doc_bounds.split_extended_origin_aligned(
                self.document.config.format.size(),
                SplitOrder::default(),
            ) {
                if !page_bounds.intersects(&viewport) {
                    continue;
                }

                let rounded_rect = gsk::RoundedRect::new(
                    graphene::Rect::from_p2d_aabb(page_bounds),
                    graphene::Size::zero(),
                    graphene::Size::zero(),
                    graphene::Size::zero(),
                    graphene::Size::zero(),
                );

                snapshot.append_border(
                    &rounded_rect,
                    &[
                        border_width as f32,
                        border_width as f32,
                        border_width as f32,
                        border_width as f32,
                    ],
                    &[
                        gdk::RGBA::from_compose_color(self.document.config.format.border_color),
                        gdk::RGBA::from_compose_color(self.document.config.format.border_color),
                        gdk::RGBA::from_compose_color(self.document.config.format.border_color),
                        gdk::RGBA::from_compose_color(self.document.config.format.border_color),
                    ],
                )
            }

            snapshot.pop();
        }

        Ok(())
    }

    /// Draw the document origin indicator cross.
    #[cfg(feature = "ui")]
    fn draw_origin_indicator_to_gtk_snapshot(
        &self,
        snapshot: &gtk4::Snapshot,
    ) -> anyhow::Result<()> {
        use gtk4::prelude::*;

        if self.document.config.format.show_origin_indicator
            && let Some(r) = &self.origin_indicator_rendernode
        {
            snapshot.append_node(r);
        }

        Ok(())
    }

    /// Draw the indicators for the bookmarked locations in the document.
    #[cfg(feature = "ui")]
    fn draw_bookmark_indicators_to_gtk_snapshot(
        &self,
        snapshot: &gtk4::Snapshot,
    ) -> anyhow::Result<()> {
        use gtk4::prelude::*;

        for r in self.bookmark_indicator_rendernodes.iter() {
            snapshot.append_node(r);
        }

        Ok(())
    }
}

/// Origin indicator bounds in document coordinate space.
fn origin_indicator_bounds() -> Aabb {
    const SIZE: Vector2 = Vector2::splat(17.);
    Aabb::from_half_extents(Vector2::ZERO, SIZE * 0.5)
}

/// Bookmark indicator bounds in document coordinate space, centered around the bookmark position.
fn bookmark_indicator_bounds() -> Aabb {
    const SIZE: Vector2 = Vector2::new(14., 19.);
    Aabb::from_half_extents(Vector2::ZERO, SIZE * 0.5)
}

fn gen_bookmark_indicator_image(scale_factor: f64) -> anyhow::Result<Image> {
    const FILL_COLOR: piet::Color = color::GNOME_BLUES[2];
    const PATH_COLOR: piet::Color = color::GNOME_BLUES[4];
    const PATH_WIDTH: f64 = 1.5;
    // The depth of the notch at the bottom of the bookmark ribbon shape.
    const NOTCH_DEPTH: f64 = 5.0;
    let bounds = bookmark_indicator_bounds();

    Image::gen_with_piet(
        |piet_cx| {
            let mins = bounds.mins + Vector2::splat(PATH_WIDTH * 0.5);
            let maxs = bounds.maxs - Vector2::splat(PATH_WIDTH * 0.5);
            let path = kurbo::BezPath::from_iter([
                kurbo::PathEl::MoveTo(kurbo::Point::new(mins[0], mins[1])),
                kurbo::PathEl::LineTo(kurbo::Point::new(maxs[0], mins[1])),
                kurbo::PathEl::LineTo(kurbo::Point::new(maxs[0], maxs[1])),
                kurbo::PathEl::LineTo(kurbo::Point::new(
                    (mins[0] + maxs[0]) * 0.5,
                    maxs[1] - NOTCH_DEPTH,
                )),
                kurbo::PathEl::LineTo(kurbo::Point::new(mins[0], maxs[1])),
                kurbo::PathEl::ClosePath,
            ]);
            piet_cx.fill(path.clone(), &FILL_COLOR);
            piet_cx.stroke_styled(
                path,
                &PATH_COLOR,
                PATH_WIDTH,
                &piet::StrokeStyle::default().line_join(piet::LineJoin::Round),
            );
            Ok(())
        },
        bounds,
        scale_factor,
    )
}

fn gen_origin_indicator_image(scale_factor: f64) -> anyhow::Result<Image> {
    const PATH_COLOR: piet::Color = color::GNOME_GREENS[4];
    const PATH_WIDTH: f64 = 1.5;
    let bounds = origin_indicator_bounds();

    Image::gen_with_piet(
        |piet_cx| {
            let path = kurbo::BezPath::from_iter([
                kurbo::PathEl::MoveTo(kurbo::Point::new(
                    bounds.mins[0] + PATH_WIDTH * 0.5,
                    bounds.mins[1] + PATH_WIDTH * 0.5,
                )),
                kurbo::PathEl::LineTo(kurbo::Point::new(
                    bounds.maxs[0] - PATH_WIDTH * 0.5,
                    bounds.maxs[1] - PATH_WIDTH * 0.5,
                )),
                kurbo::PathEl::MoveTo(kurbo::Point::new(
                    bounds.mins[0] + PATH_WIDTH * 0.5,
                    bounds.maxs[1] - PATH_WIDTH * 0.5,
                )),
                kurbo::PathEl::LineTo(kurbo::Point::new(
                    bounds.maxs[0] - PATH_WIDTH * 0.5,
                    bounds.mins[1] + PATH_WIDTH * 0.5,
                )),
            ]);
            piet_cx.stroke_styled(
                path,
                &PATH_COLOR,
                PATH_WIDTH,
                &piet::StrokeStyle::default().line_cap(piet::LineCap::Round),
            );
            Ok(())
        },
        bounds,
        scale_factor,
    )
}
