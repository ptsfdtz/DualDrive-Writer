//! Project edits share history; view settings and image tracing preferences
//! only affect the current window until a drawing is added or replaced.
use super::*;

#[derive(Clone, Copy)]
enum Measure {
    Size,
    Spacing,
    Leading,
    Sides,
    Ends,
    Threshold,
}

fn hint(text: impl Into<SharedString>) -> Div {
    label(text).text_size(px(12.))
}

impl Writer {
    pub(super) fn settings(&self, cx: &mut Context<Self>, ready: bool) -> Div {
        let panel = self.studio.panel;
        let tabs = [
            ("文字", Panel::Text),
            ("排版", Panel::Layout),
            ("绘图", Panel::Art),
            ("图层", Panel::Layers),
        ];
        let head = row()
            .gap_1()
            .p_2()
            .flex_shrink_0()
            .children(tabs.into_iter().map(|(name, next)| {
                tool(
                    cx,
                    name,
                    next == panel,
                    self.can_design(),
                    move |t, w, _| {
                        t.focus.focus(w);
                        let s = &mut t.studio;
                        s.panel = next;
                        if next != Panel::Art {
                            s.instrument = Tool::Select;
                        }
                        if matches!(next, Panel::Art | Panel::Layers) {
                            s.reset_view(true);
                        }
                    },
                )
                .flex_1()
                .h(px(33.))
                .font_weight(FontWeight::SEMIBOLD)
            }));
        let body = match panel {
            Panel::Text => self.text_options(cx),
            Panel::Layout => self.layout_options(cx),
            Panel::Art => self.art_options(cx),
            Panel::Layers => self.layer_options(cx),
        };
        // Only the options scroll. Pause and stop remain in the same place.
        let options = col()
            .px_3()
            .py_2()
            .gap(px(6.))
            .flex_shrink_0()
            .child(body)
            .child(rule())
            .child(self.speed_panel(cx))
            .child(self.pen_profiles(cx));
        card()
            .w(px(344.))
            .flex_shrink_0()
            .child(head)
            .child(rule())
            .child(
                col()
                    .id(("job-settings", panel as usize))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(options),
            )
            .child(self.job_controls(cx, ready))
    }

    fn edit_project(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Project)) {
        if !self.can_design() {
            return;
        }
        let mut p = self.studio.project.clone();
        edit(&mut p);
        self.commit(p, self.studio.selected, cx);
    }

    fn text_options(&self, cx: &mut Context<Self>) -> Div {
        let st = &self.studio;
        let p = &st.project;
        let edit = self.can_design();
        let (cols, rows) = p.layout.capacity();
        let intro = row()
            .justify_between()
            .child(title("书写内容"))
            .child(if p.text_visible {
                hint(format!("{cols} 列 × {rows} 行"))
            } else {
                hint("文字已隐藏").text_color(rgb(AMBER))
            });
        let editor = div()
            .border_1()
            .border_color(rgb(RULE))
            .rounded(px(7.))
            .px_2()
            .py_1()
            .bg(rgb(0xf9fbfd))
            .when(edit, |d| d.child(st.editor.clone()))
            .when(!edit, |d| {
                d.child(
                    label(p.text.chars().take(140).collect::<String>())
                        .h(px(84.))
                        .overflow_hidden(),
                )
            });
        let clipboard = row()
            .gap_1()
            .child(
                tool(cx, "导入文档", false, edit, |t, _, cx| {
                    t.open_file(false, cx)
                })
                .flex_1(),
            )
            .child(
                tool(cx, "粘贴", false, edit, |t, _, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        t.replace_content(text, cx);
                    } else {
                        t.message = "剪贴板里没有文字".into();
                    }
                })
                .flex_1(),
            )
            .child(
                tool(cx, "样文", false, edit, |t, _, cx| {
                    t.replace_content(sample(), cx)
                })
                .flex_1(),
            )
            .child(
                tool(cx, "清空", false, edit, |t, w, cx| {
                    t.replace_content(String::new(), cx);
                    t.studio.editor.read(cx).focus_handle(cx).focus(w);
                })
                .flex_1(),
            );
        let mut controls = col().gap(px(6.)).child(intro);
        if st.sheets.len() > 1
            && let Some((name, _)) = st.sheets.get(st.sheet)
        {
            let i = st.sheet;
            let n = st.sheets.len();
            controls = controls.child(
                row()
                    .gap_1()
                    .child(tool(
                        cx,
                        "上一表",
                        false,
                        edit && i > 0,
                        move |t, _, cx| t.show_sheet(i.saturating_sub(1), cx),
                    ))
                    .child(hint(format!("{} / {n}  {name}", i + 1)).flex_1().truncate())
                    .child(tool(
                        cx,
                        "下一表",
                        false,
                        edit && i + 1 < n,
                        move |t, _, cx| t.show_sheet(i + 1, cx),
                    )),
            );
        }
        let single = p.font == Typeface::Single;
        let styles = [
            (if single { "原笔顺" } else { "原轮廓" }, Style::Original),
            ("少空移", Style::Neat),
            (
                if single {
                    "快速连笔"
                } else {
                    "时间优先"
                },
                Style::Fast,
            ),
        ];
        let path_note = match (single, p.style) {
            (false, _) => "沿字体轮廓描边，内外轮廓之间抬笔",
            (true, Style::Original) => "按字库顺序书写，保留每一笔",
            (true, Style::Neat) => "调整字内顺序和方向，保留原有线条",
            (true, Style::Fast) => "字内相邻笔画可连写，优先缩短用时",
        };
        controls
            .child(editor)
            .child(clipboard)
            .child(rule())
            .child(self.font_options(cx))
            .child(rule())
            .child(
                row()
                    .gap_1()
                    .children(styles.into_iter().map(|(label, style)| {
                        tool(cx, label, style == p.style, edit, move |t, _, cx| {
                            t.edit_project(cx, |p| p.style = style);
                        })
                        .flex_1()
                    })),
            )
            .child(hint(path_note))
    }

    fn font_options(&self, cx: &mut Context<Self>) -> Div {
        let fonts = [
            Typeface::Single,
            Typeface::Kai,
            Typeface::Song,
            Typeface::Hei,
            Typeface::Fang,
            Typeface::YaHei,
        ];
        let selected = self.studio.project.font;
        col()
            .gap_2()
            .child(row().gap_1().children(fonts.into_iter().map(|font| {
                tool(
                    cx,
                    font.name(),
                    selected == font,
                    self.can_design(),
                    move |t, _, cx| {
                        t.edit_project(cx, |p| p.font = font);
                    },
                )
                .px_1()
                .flex_1()
            })))
            .child(self.measure(cx, Measure::Size))
    }

    fn measure(&self, cx: &mut Context<Self>, k: Measure) -> Div {
        let s = &self.studio;
        let l = s.project.layout;
        let (name, value, min, max, step) = match k {
            Measure::Size => ("字号", l.size, 3., 40., 0.2),
            Measure::Spacing => ("字间距", l.spacing, 0., 10., 0.1),
            Measure::Leading => ("行间距", l.leading, 0., 20., 0.1),
            Measure::Sides => ("左右页边距", l.left, 0., 80., 0.5),
            Measure::Ends => ("上下页边距", l.top, 0., 120., 0.5),
            Measure::Threshold => ("黑白阈值", f32::from(s.threshold), 0., 255., 5.),
        };
        let display = if matches!(k, Measure::Threshold) {
            format!("{value:.0} / 255")
        } else {
            format!("{value:.1} mm")
        };
        let adjust = |add: bool| {
            let active = self.can_design() && if add { value < max } else { value > min };
            row()
                .id(("design-measure", k as usize * 2 + usize::from(add)))
                .w(px(38.))
                .h(px(28.))
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(0xf2f5f8))
                .text_color(rgb(if active { DARK } else { 0xa6b3bf }))
                .text_size(px(17.))
                .child(if add { "+" } else { "−" })
                .when(active, |b| {
                    b.cursor_pointer()
                        .hover(|b| b.bg(rgb(MINT)))
                        .on_click(cx.listener(move |t, e: &ClickEvent, _, cx| {
                            let scale = if e.modifiers().shift { 5. } else { 1. };
                            let delta = if add { step } else { -step };
                            let v = ((value + delta * scale) * 10.)
                                .round()
                                .clamp(min * 10., max * 10.)
                                / 10.;
                            if matches!(k, Measure::Threshold) {
                                t.studio.threshold = v as u8;
                            } else {
                                t.edit_project(cx, |p| match k {
                                    Measure::Size => p.layout.size = v,
                                    Measure::Spacing => p.layout.spacing = v,
                                    Measure::Leading => p.layout.leading = v,
                                    Measure::Sides => p.layout.left = v,
                                    Measure::Ends => p.layout.top = v,
                                    Measure::Threshold => unreachable!(),
                                });
                            }
                            cx.notify();
                        }))
                })
        };
        row()
            .child(label(name).flex_1())
            .child(adjust(false))
            .child(
                row()
                    .w(px(95.))
                    .justify_center()
                    .font_weight(FontWeight::MEDIUM)
                    .child(display),
            )
            .child(adjust(true))
    }

    fn layout_options(&self, cx: &mut Context<Self>) -> Div {
        let l = self.studio.project.layout;
        let (cols, rows) = l.capacity();
        let edit = self.can_design();
        col()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(title("字体与版面"))
                    .child(tool(cx, "恢复排版", false, edit, |t, _, cx| {
                        t.edit_project(cx, |p| {
                            p.layout = TextLayout::default();
                            p.font = Typeface::default();
                        });
                    })),
            )
            .child(self.font_options(cx))
            .child(
                row().gap_1().children(
                    ["左对齐", "居中对齐", "右对齐"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, name)| {
                            tool(cx, name, l.align == i as u8, edit, move |t, _, cx| {
                                t.edit_project(cx, |p| p.layout.align = i as u8);
                            })
                            .flex_1()
                        }),
                ),
            )
            .child(rule())
            .children(
                [
                    Measure::Spacing,
                    Measure::Leading,
                    Measure::Sides,
                    Measure::Ends,
                ]
                .into_iter()
                .map(|m| self.measure(cx, m)),
            )
            .child(hint("按住 Shift 点加减按钮可五倍调节"))
            .child(
                row()
                    .rounded(px(6.))
                    .bg(rgb(MINT))
                    .px_2()
                    .py_1()
                    .justify_between()
                    .child(label(format!("A4  ·  {cols} 列 × {rows} 行")).text_color(rgb(TEAL)))
                    .child(label(format!("每页 {} 格", cols * rows)).text_color(rgb(TEAL))),
            )
    }

    fn art_options(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.studio;
        let edit = self.can_design();
        let image = s.last_image.as_ref();
        col()
            .gap_2()
            .child(row().justify_between().child(title("导入图形")).child(tool(
                cx,
                "选择图片",
                false,
                edit,
                |t, _, cx| t.open_file(false, cx),
            )))
            .child(hint("SVG 保留线条，PNG 和 JPEG 可描摹"))
            .child(
                row()
                    .gap_1()
                    .children([("提取轮廓", false), ("水平排线", true)].into_iter().map(
                        |(name, hatch)| {
                            tool(cx, name, s.hatch == hatch, edit, move |t, _, _| {
                                t.studio.hatch = hatch
                            })
                            .flex_1()
                        },
                    )),
            )
            .child(self.measure(cx, Measure::Threshold))
            .child(
                row()
                    .gap_2()
                    .child(
                        hint(image.map_or_else(
                            || "适用于下一张位图".to_owned(),
                            |(name, _, _)| name.clone(),
                        ))
                        .flex_1()
                        .truncate(),
                    )
                    .child(tool(
                        cx,
                        "重新描摹",
                        false,
                        edit && image.is_some(),
                        |t, _, cx| t.retrace(cx),
                    )),
            )
            .child(rule())
            .child(
                row()
                    .justify_between()
                    .child(title("添加模板"))
                    .child(hint("模板线条会实际绘制")),
            )
            .child(
                row().gap_1().children(
                    ["画框", "横线纸", "方格纸", "万花尺"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, name)| {
                            tool(cx, name, false, edit, move |t, _, cx| {
                                if t.add_art(Layer::template(i as u8), cx).is_some() {
                                    t.studio.instrument = Tool::Select;
                                    t.studio.reset_view(true);
                                    t.message =
                                        format!("已添加{name} · 拖动线条可移动，在「图层」中调整");
                                }
                            })
                            .flex_1()
                        }),
                ),
            )
            .child(hint("用画布上方的工具在纸面绘图，选中线条可拖动。"))
    }

    fn layer_options(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.studio;
        let p = &s.project;
        let edit = self.can_design();
        let n = p.art.len();
        let active = s.selected.and_then(|i| p.art.get(i));
        let mut body = col()
            .gap_2()
            .child(
                row()
                    .justify_between()
                    .child(title("图层顺序"))
                    .child(hint(format!(
                        "{} / {n} 层可见",
                        p.art.iter().filter(|l| l.visible).count()
                    ))),
            );
        if n == 0 {
            body = body.child(label("还没有图层，可导入图片或在画布绘制。").py_2());
        } else {
            let list = col()
                .id("design-layers")
                .max_h(px(122.))
                .overflow_y_scroll()
                .children(p.art.iter().enumerate().map(|(i, l)| {
                    let selected = s.selected == Some(i);
                    row()
                        .id(("design-layer", i))
                        .h(px(30.))
                        .flex_shrink_0()
                        .px_2()
                        .gap_2()
                        .rounded(px(5.))
                        .bg(rgb(if selected { MINT } else { WHITE }))
                        .child(hint((i + 1).to_string()).w(px(24.)))
                        .child(label(l.name.clone()).flex_1().truncate().text_color(rgb(
                            if selected {
                                TEAL
                            } else if l.visible {
                                DARK
                            } else {
                                FAINT
                            },
                        )))
                        .child(hint(if l.visible {
                            format!("{} 条线", l.paths.len())
                        } else {
                            "已隐藏".to_owned()
                        }))
                        .when(edit, |b| {
                            b.cursor_pointer()
                                .hover(|b| b.bg(rgb(0xe9f4f5)))
                                .on_click(cx.listener(move |t, _, w, cx| {
                                    t.focus.focus(w);
                                    t.studio.instrument = Tool::Select;
                                    t.studio.selected = Some(i);
                                    t.studio.submitted = false;
                                    cx.notify();
                                }))
                        })
                }));
            body = body.child(list);
            let selected = edit && active.is_some();
            let hide = if active.is_some_and(|l| !l.visible) {
                "显示"
            } else {
                "隐藏"
            };
            let rows: [&[(&str, Change)]; 3] = [
                &[
                    ("提前", Change::Earlier),
                    ("延后", Change::Later),
                    (hide, Change::Hide),
                    ("复制", Change::Copy),
                ],
                &[
                    ("放大", Change::Scale(1.1)),
                    ("缩小", Change::Scale(1. / 1.1)),
                    ("旋转 90°", Change::Turn),
                    ("镜像", Change::Mirror),
                ],
                &[
                    ("居中", Change::Center),
                    ("适配纸张", Change::Fit),
                    ("删除", Change::Delete),
                ],
            ];
            for buttons in rows {
                body = body.child(row().gap_1().children(buttons.iter().copied().map(
                    |(name, change)| {
                        let enabled = selected
                            && match change {
                                Change::Earlier => s.selected != Some(0),
                                Change::Later => s.selected != Some(n - 1),
                                _ => true,
                            };
                        tool(cx, name, false, enabled, move |t, _, cx| {
                            t.change_layer(change, cx)
                        })
                        .flex_1()
                        .when(enabled && matches!(change, Change::Delete), |b| {
                            b.text_color(rgb(RED))
                        })
                    },
                )));
            }
        }
        body.child(rule())
            .child(
                row()
                    .gap_1()
                    .children([("先写字", false), ("先画图", true)].into_iter().map(
                        |(name, art_first)| {
                            tool(cx, name, p.art_first == art_first, edit, move |t, _, cx| {
                                t.edit_project(cx, |p| p.art_first = art_first);
                            })
                            .flex_1()
                        },
                    )),
            )
            .child(
                row()
                    .gap_1()
                    .child(
                        tool(
                            cx,
                            if p.text_visible {
                                "隐藏文字"
                            } else {
                                "显示文字"
                            },
                            false,
                            edit,
                            |t, _, cx| {
                                t.edit_project(cx, |p| p.text_visible = !p.text_visible);
                            },
                        )
                        .flex_1(),
                    )
                    .child(
                        tool(
                            cx,
                            if p.optimize {
                                "空移优化 · 开"
                            } else {
                                "空移优化 · 关"
                            },
                            p.optimize,
                            edit,
                            |t, _, cx| {
                                t.edit_project(cx, |p| p.optimize = !p.optimize);
                            },
                        )
                        .flex_1(),
                    ),
            )
            .child(hint("按列表顺序逐层绘制，优化只调整层内的线条。"))
    }
}
