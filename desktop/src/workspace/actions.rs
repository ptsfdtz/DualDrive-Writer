//! File I/O only changes the draft. Device settings never come from an imported file.
use super::*;
use dualdrive_writer::{office, raster, vector};
use std::{path::Path, sync::Arc};
enum Imported {
    Project(Project),
    Text(Vec<(String, String)>),
    Drawing(Layer, Option<Arc<[u8]>>),
}
fn read(path: &Path, project: bool, threshold: u8, hatch: bool) -> Result<Imported, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if project && ext != "ddw" {
        return Err("打开工程请选择 .ddw，其他文件请使用「导入」".into());
    }
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > crate::design::MAX_FILE {
        return Err("文件超过 16 MiB，请先精简".into());
    }
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match ext.as_str() {
        "ddw" => Ok(Imported::Project(Project::open(&data)?)),
        "txt" => {
            if data.len() > 65536 {
                return Err("文本超过 64 KiB，请先拆分".into());
            }
            let text = String::from_utf8(data).map_err(|_| "请将 TXT 另存为 UTF-8")?;
            Ok(Imported::Text(vec![(
                "正文".into(),
                text.trim_start_matches('\u{feff}').to_owned(),
            )]))
        }
        "docx" | "xls" | "xlsx" | "xlsm" | "xlsb" => {
            office::import(&data, &ext).map(Imported::Text)
        }
        "svg" => Ok(Imported::Drawing(
            Layer::imported(&name, vector::import_svg(&data)?)?,
            None,
        )),
        "png" | "jpg" | "jpeg" => Ok(Imported::Drawing(
            Layer::imported(&name, raster::trace(&data, threshold, hatch)?)?,
            Some(data.into()),
        )),
        _ => Err("支持 DOCX、XLSX、XLS、XLSM、XLSB、TXT、SVG、PNG、JPEG 和 DDW".into()),
    }
}

impl Writer {
    pub(super) fn can_design(&self) -> bool {
        !self.live.busy() && !self.studio.loading
    }
    pub(super) fn commit(
        &mut self,
        mut project: Project,
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_design() {
            return;
        }
        if let Err(e) = project.check() {
            self.message = e;
            return;
        }
        project.page = project.page.min(project.pages().len() - 1);
        let st = &mut self.studio;
        if st.project == project {
            return;
        }
        st.checkpoint();
        st.project = project;
        st.selected = selected.filter(|&i| i < st.project.art.len());
        st.sync_editor(cx);
        st.plan(cx);
    }
    pub(super) fn history_step(&mut self, redo: bool, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        let s = &mut self.studio;
        let (from, to) = if redo {
            (&mut s.redo, &mut s.history)
        } else {
            (&mut s.history, &mut s.redo)
        };
        let Some(proj) = from.pop() else {
            return;
        };
        to.push(Snapshot {
            project: std::mem::replace(&mut s.project, proj.project),
            sheets: std::mem::replace(&mut s.sheets, proj.sheets),
            sheet: std::mem::replace(&mut s.sheet, proj.sheet),
        });
        s.last_image = None;
        s.selected = None;
        s.sync_editor(cx);
        s.plan(cx);
        self.message = if redo { "已重做" } else { "已撤销" }.into();
    }
    pub(super) fn new_sheet(&mut self, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        self.commit(Project::default(), None, cx);
        self.studio.reset_view(true);
        self.studio.panel = Panel::Art;
        self.studio.instrument = Tool::Pen;
        self.studio.sheets = Rc::default();
        self.studio.last_image = None;
        self.message = "空白画布 · 在纸上拖动绘图，或导入文件".into();
    }
    pub(super) fn add_art(&mut self, l: Layer, cx: &mut Context<Self>) -> Option<usize> {
        if !self.can_design() || l.paths.is_empty() {
            return None;
        }
        let mut p = self.studio.project.clone();
        let index = p.art.len();
        if index == 0 && self.studio.history.is_empty() && p.text == sample() {
            p.text.clear();
        }
        p.art.push(l);
        if let Err(e) = p.check() {
            self.message = e;
            return None;
        }
        self.commit(p, Some(index), cx);
        Some(index)
    }
    pub(super) fn change_layer(&mut self, cmd: Change, cx: &mut Context<Self>) {
        let Some(i) = self.studio.selected else {
            return;
        };
        let mut p = self.studio.project.clone();
        let selected = p.change(i, cmd);
        if matches!(
            cmd,
            Change::Delete | Change::Earlier | Change::Later | Change::Copy
        ) {
            self.studio.last_image = None;
        }
        self.commit(p, selected, cx);
    }
    pub(super) fn save_project(&mut self, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        let st = &self.studio;
        if let Err(e) = st.project.check() {
            self.message = e;
            return;
        }
        let project = st.project.clone();
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let picker = cx.prompt_for_new_path(&dir, Some("图文工程.ddw"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = picker.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let data = serde_json::to_vec(&project).map_err(|e| e.to_string())?;
                    if path.extension().is_none() {
                        path.set_extension("ddw");
                        use std::io::Write;
                        std::fs::File::create_new(&path)
                            .and_then(|mut f| f.write_all(&data))
                            .map_err(|e| e.to_string())?;
                    } else if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("ddw"))
                    {
                        std::fs::write(&path, data).map_err(|e| e.to_string())?;
                    } else {
                        return Err("请使用 .ddw 扩展名".to_string());
                    }
                    Ok(format!("工程已保存 · {}", path.display()))
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.message = result.unwrap_or_else(|e| format!("保存失败 · {e}"));
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn open_file(&mut self, project: bool, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if project {
                    "打开 DDW 工程"
                } else {
                    "导入文档、表格或图形"
                }
                .into(),
            ),
        });
        let (threshold, hatch) = (self.studio.threshold, self.studio.hatch);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let display = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if this
                .update(cx, |t, cx| {
                    if !t.can_design() {
                        return false;
                    }
                    t.studio.loading = true;
                    t.message = format!("正在导入 {display}");
                    cx.notify();
                    true
                })
                .ok()
                != Some(true)
            {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move { read(&path, project, threshold, hatch) })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.studio.loading = false;
                t.finish_import(result, display, cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn finish_import(
        &mut self,
        result: Result<Imported, String>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.busy() {
            self.message = "设备忙，未替换当前工程".into();
            return;
        }
        self.message = format!("已导入 {name}");
        match result {
            Err(e) => self.message = format!("导入失败 · {e}"),
            Ok(Imported::Text(items)) => {
                if items.is_empty() {
                    self.message = "文件中没有文字".into();
                    return;
                }
                let mut p = self.studio.project.clone();
                p.text = items[0].1.replace("\r\n", "\n").replace('\r', "\n");
                p.text_visible = true;
                p.page = 0;
                self.commit(p, None, cx);
                self.studio.sheets = Rc::new(items);
                self.studio.sheet = 0;
                self.message = format!(
                    "已导入 {name} · 共 {} 页，绘写与导出仅处理当前页",
                    self.studio.page_count
                );
                self.studio.panel = Panel::Text;
                self.studio.instrument = Tool::Select;
                self.studio.reset_view(false);
            }
            Ok(Imported::Project(p)) => {
                self.commit(p, None, cx);
                self.studio.sheets = Rc::default();
                self.studio.last_image = None;
                self.studio.panel = if self.studio.project.art.is_empty() {
                    Panel::Text
                } else {
                    Panel::Layers
                };
                self.studio.reset_view(true);
                self.studio.instrument = Tool::Select;
            }
            Ok(Imported::Drawing(l, data)) => {
                if let Some(i) = self.add_art(l, cx) {
                    self.studio.last_image = data.map(|b| (name, b, i));
                    self.studio.panel = if self.studio.last_image.is_some() {
                        Panel::Art
                    } else {
                        Panel::Layers
                    };
                    self.studio.reset_view(true);
                    self.studio.instrument = Tool::Select;
                    self.message = "已添加图层 · 拖动线条可移动，切到「图层」调整大小与顺序".into();
                }
            }
        }
    }
    pub(super) fn show_sheet(&mut self, i: usize, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        let Some((name, text)) = self.studio.sheets.get(i) else {
            return;
        };
        let mut p = self.studio.project.clone();
        p.text = text.replace("\r\n", "\n").replace('\r', "\n");
        p.text_visible = true;
        p.page = 0;
        self.message = format!("已载入 {name} · 文本按当前排版分页，图层保留");
        let previous = self.studio.sheet;
        if previous < self.studio.sheets.len()
            && self.studio.sheets[previous].1 != self.studio.project.text
        {
            Rc::make_mut(&mut self.studio.sheets)[previous]
                .1
                .clone_from(&self.studio.project.text);
        }
        self.commit(p, None, cx);
        self.studio.sheet = i;
    }
    pub(super) fn retrace(&mut self, cx: &mut Context<Self>) {
        if !self.can_design() {
            return;
        }
        let Some((name, data, i)) = self.studio.last_image.clone() else {
            return;
        };
        let (threshold, hatch) = (self.studio.threshold, self.studio.hatch);
        self.studio.loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { Layer::imported(&name, raster::trace(&data, threshold, hatch)?) },
                )
                .await;
            let _ = this.update(cx, |t, cx| {
                t.studio.loading = false;
                if !t.live.busy() {
                    match result {
                        Ok(l) if i < t.studio.project.art.len() => {
                            let mut p = t.studio.project.clone();
                            p.art[i] = l;
                            t.commit(p, Some(i), cx);
                            t.message = "已重新描摹，图层按纸面重新适配".into();
                        }
                        Err(e) => t.message = e,
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Studio {
    fn sync_editor(&self, cx: &mut Context<Writer>) {
        if self.editor.read(cx).text != self.project.text {
            self.editor
                .update(cx, |ed, cx| ed.set_text(self.project.text.clone(), cx));
        }
    }
    pub(super) fn reset_view(&mut self, full: bool) {
        self.zoom = 1.;
        self.pan = [0., 0.];
        self.pan_drag = None;
        self.full = full;
        self.paths = Default::default();
    }
}
impl Writer {
    pub(super) fn file_bar(&self, cx: &mut Context<Self>) -> Div {
        let can = self.can_design();
        let s = &self.studio;
        row()
            .h(px(44.))
            .px_5()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(RULE))
            .bg(rgb(WHITE))
            .child(tool(cx, "新建画布", false, can, |t, w, cx| {
                t.focus.focus(w);
                t.new_sheet(cx)
            }))
            .child(tool(cx, "打开工程", false, can, |t, _, cx| {
                t.open_file(true, cx)
            }))
            .child(tool(cx, "保存工程", false, can, |t, _, cx| {
                t.save_project(cx)
            }))
            .child(tool(cx, "导入文件", true, can, |t, _, cx| {
                t.open_file(false, cx)
            }))
            .child(
                label("Word  /  Excel  /  TXT  /  SVG  /  PNG  /  JPG")
                    .overflow_hidden()
                    .flex_1(),
            )
            .child(tool(
                cx,
                "撤销",
                false,
                can && !s.history.is_empty(),
                |t, _, cx| t.history_step(false, cx),
            ))
            .child(tool(
                cx,
                "重做",
                false,
                can && !s.redo.is_empty(),
                |t, _, cx| t.history_step(true, cx),
            ))
    }
    pub(super) fn drawing_bar(&self, cx: &mut Context<Self>) -> Div {
        let allowed = self.can_design();
        row()
            .flex_shrink_0()
            .gap_1()
            .px_3()
            .h(px(40.))
            .children(
                [
                    Tool::Select,
                    Tool::Pen,
                    Tool::Line,
                    Tool::Box,
                    Tool::Ellipse,
                    Tool::Star,
                ]
                .into_iter()
                .map(|tool_id| {
                    tool(
                        cx,
                        tool_id.name(),
                        self.studio.instrument == tool_id,
                        allowed,
                        move |t, w, _| {
                            t.focus.focus(w);
                            let s = &mut t.studio;
                            s.instrument = tool_id;
                            s.drag = None;
                            if tool_id != Tool::Select {
                                if !s.full && matches!(s.panel, Panel::Text | Panel::Layout) {
                                    s.reset_view(true);
                                }
                                s.panel = Panel::Art;
                                t.message = "在白色纸面上拖动绘制，按 Esc 取消当前笔画".into();
                            } else {
                                t.message = "拖动图形可移动，拖动空白处平移视图，滚轮缩放".into();
                            }
                        },
                    )
                    .flex_1()
                }),
            )
            .child(
                tool(cx, "吸附", self.studio.snap, allowed, |t, _, _| {
                    t.studio.snap = !t.studio.snap;
                    t.message = if t.studio.snap {
                        "已开启 1 mm 网格吸附"
                    } else {
                        "已关闭网格吸附"
                    }
                    .into();
                })
                .flex_1(),
            )
    }
    pub(super) fn zoom_bar(&self, cx: &mut Context<Self>) -> Div {
        let zoom = self.studio.zoom;
        row()
            .gap_1()
            .flex_shrink_0()
            .child(
                tool(cx, "－", false, zoom > 0.25, |t, _, _| {
                    t.studio.magnify(0.8, None)
                })
                .h(px(23.)),
            )
            .child(
                label(format!("{:.0}%", 100. * zoom))
                    .w(px(45.))
                    .text_center(),
            )
            .child(
                tool(cx, "＋", false, zoom < 12., |t, _, _| {
                    t.studio.magnify(1.25, None)
                })
                .h(px(23.)),
            )
    }
    pub(super) fn page_bar(&self, cx: &mut Context<Self>) -> Div {
        let page = self.studio.project.page;
        let n = self.studio.page_count;
        let enabled = self.can_design();
        row()
            .gap_1()
            .flex_shrink_0()
            .when(n > 1, |r| {
                r.child(
                    tool(cx, "上一页", false, enabled && page > 0, |t, _, cx| {
                        t.studio.project.page = t.studio.project.page.saturating_sub(1);
                        t.studio.plan(cx);
                    })
                    .h(px(23.))
                    .px_1(),
                )
                .child(label(format!("{} / {n}", page + 1)))
                .child(
                    tool(
                        cx,
                        "下一页",
                        false,
                        enabled && page + 1 < n,
                        |t, _, cx| {
                            t.studio.project.page += 1;
                            t.studio.plan(cx);
                        },
                    )
                    .h(px(23.))
                    .px_1(),
                )
            })
            .when(n == 1, |r| r.child(label("210 × 297 mm")))
    }
}
#[cfg(test)]
mod tests {
    use super::{Imported, Path, Project, read};
    #[test]
    fn distribute_real_office_and_svg_samples_to_the_preview() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../import/绘图示例");
        for (name, num, word) in [
            ("Word 调试稿.docx", 1, "绘图小样"),
            ("Excel 清单.xlsx", 2, "铅笔"),
        ] {
            let Imported::Text(sheets) = read(&root.join(name), false, 128, false).unwrap() else {
                panic!()
            };
            assert_eq!(sheets.len(), num);
            assert!(sheets[0].1.contains(word));
            if num == 2 {
                assert_eq!(sheets[1].0, "小样");
                assert!(sheets[1].1.contains("雪山归帆"));
            }
            for (_, text) in sheets {
                let project = Project {
                    text,
                    ..Default::default()
                };
                let doc = project.document().unwrap();
                assert!(doc.chars > 0);
                assert!(doc.svg().contains("<path "));
            }
        }
        for name in ["雪山归帆.svg", "秋樱与青瓷.svg"] {
            let Imported::Drawing(l, None) = read(&root.join(name), false, 128, false).unwrap()
            else {
                panic!()
            };
            let project = Project {
                art: vec![l],
                ..Default::default()
            };
            let doc = project.document().unwrap();
            assert!(doc.strokes.len() > 40);
            assert_eq!(doc.svg().matches("<path ").count(), doc.strokes.len());
            let paths = dualdrive_writer::trajectory::plan_document(
                dualdrive_writer::motion::CENTER,
                &doc.strokes,
                dualdrive_writer::motion::Rates::FAST,
            )
            .unwrap();
            assert_eq!(paths.last().unwrap().to, dualdrive_writer::motion::CENTER);
        }
    }
    #[test]
    fn font_and_page_choice_survive_saving_a_design() {
        let mut p = Project {
            text: "章一\n章二\n章三\n章四".into(),
            ..Default::default()
        };
        p.layout.size = 30.;
        p.layout.top = 110.;
        assert_eq!(p.pages(), ["章一\n章二", "章三\n章四"]);
        p.page = 1;
        let one = p.document().unwrap();
        assert_eq!(one.chars, 4);
        p.font = super::Typeface::Kai;
        let q = Project::open(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(q, p);
        #[cfg(target_os = "windows")]
        if std::path::Path::new("C:/Windows/Fonts/simkai.ttf").exists() {
            assert_ne!(one.strokes, q.document().unwrap().strokes);
        }
    }
}
