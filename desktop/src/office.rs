//! Read document text and saved cell values from memory. No Office automation,
//! macro execution, worksheet evaluation, or external relationship resolution.
use calamine::{Cell, DataRef, DataType, Reader, SheetType, Xls, Xlsb, Xlsx};
use roxmltree::Node;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};
use zip::ZipArchive;

const ITEM: usize = 64 * 1024;
const TOTAL: usize = 1024 * 1024;
const LARGE: &str = "正文或单张表排版后超过 64 KiB，请拆分内容或缩小表格范围";
const BROKEN: &str = "Office 文件不完整或已加密，请另存为未加密的文件";
const BOOK: &str = "无法读取 Excel 工作簿，请检查文件格式或另存为 XLSX";
type Sheets = Vec<(String, String)>;

pub fn import(bytes: &[u8], ext: &str) -> Result<Sheets, String> {
    if bytes.is_empty() {
        return Err("Office 文件为空".into());
    }
    if bytes.len() > 16 * TOTAL {
        return Err("Office 文件超过 16 MiB，请先拆分文件".into());
    }
    // Some older binary records can be malformed. Don't lose the open project
    // if a third-party decoder rejects a truncated input by panicking.
    std::panic::catch_unwind(|| read(bytes, ext)).map_err(|_| BROKEN.to_owned())?
}

fn read(bytes: &[u8], ext: &str) -> Result<Sheets, String> {
    match ext {
        "xls" => {
            check_xls(bytes)?;
            return workbook::<Xls<_>>(bytes, |book, name| {
                let range = book.worksheet_range(name).map_err(|_| BOOK)?;
                let (r, c) = range.start().unwrap_or_default();
                let mut grid = Grid::default();
                for (row, col, v) in range.used_cells() {
                    grid.value((row + r as usize, col + c as usize), v)?;
                }
                Ok(grid)
            });
        }
        "xlsx" | "xlsm" | "xlsb" | "docx" => (),
        _ => return Err("请选择 DOCX、XLSX、XLSM、XLSB 或 XLS 文件".into()),
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| BROKEN)?;
    if ext == "docx" {
        return word(&mut zip);
    }
    let mut size = 0u64;
    for index in 0..zip.len() {
        let file = zip.by_index_raw(index).map_err(|_| BROKEN)?;
        if file.encrypted() {
            return Err(BROKEN.into());
        }
        size = size.saturating_add(file.size());
        if size > 64 * TOTAL as u64 {
            return Err("工作簿解压后超过 64 MiB，请拆分文件".into());
        }
    }
    drop(zip);
    if ext == "xlsb" {
        workbook::<Xlsb<_>>(bytes, |book, name| {
            let mut cells = book.worksheet_cells_reader(name).map_err(|_| BOOK)?;
            collect(|| cells.next_cell())
        })
    } else {
        workbook::<Xlsx<_>>(bytes, |book, name| {
            let mut cells = book.worksheet_cells_reader(name).map_err(|_| BOOK)?;
            collect(|| cells.next_cell())
        })
    }
}

fn workbook<'a, B: Reader<Cursor<&'a [u8]>>>(
    bytes: &'a [u8],
    mut sheet: impl FnMut(&mut B, &str) -> Result<Grid, String>,
) -> Result<Sheets, String> {
    let mut book = B::new(Cursor::new(bytes)).map_err(|_| BOOK)?;
    let mut result = Vec::new();
    let mut total = 0;
    for info in book.sheets_metadata().to_vec() {
        if info.typ != SheetType::WorkSheet {
            continue;
        }
        let text = sheet(&mut book, &info.name)
            .and_then(Grid::render)
            .map_err(|e| format!("工作表「{}」{e}", info.name))?;
        if text.trim().is_empty() {
            continue;
        }
        total += info.name.len() + text.len();
        if total > TOTAL {
            return Err("工作簿文本超过 1 MiB，请拆分工作表".into());
        }
        result.push((info.name, text));
    }
    if result.is_empty() {
        return Err("没有可导入的单元格内容，公式请先在 Excel 中计算并保存".into());
    }
    Ok(result)
}

// Modern sheets may declare an enormous rectangular dimension for only two
// used cells. Stream existing records and never allocate that rectangle.
fn collect<'a, E>(
    mut next: impl FnMut() -> Result<Option<Cell<DataRef<'a>>>, E>,
) -> Result<Grid, String> {
    let mut grid = Grid::default();
    while let Some(cell) = next().map_err(|_| BOOK)? {
        let (row, col) = cell.get_position();
        grid.value((row as usize, col as usize), cell.get_value())?;
    }
    Ok(grid)
}

#[derive(Default)]
struct Grid {
    // (source row, line within a multiline cell, column)
    lines: BTreeMap<(usize, usize, usize), String>,
    widths: Vec<usize>,
    bytes: usize,
}

impl Grid {
    fn value(&mut self, pos: (usize, usize), v: &impl DataType) -> Result<(), String> {
        if v.is_empty() {
            return Ok(());
        }
        if let Some(s) = v
            .get_string()
            .or_else(|| v.get_datetime_iso())
            .or_else(|| v.get_duration_iso())
        {
            return self.add(pos, s);
        }
        let s = if let Some(d) = v.get_datetime() {
            let days = d.as_f64();
            if !days.is_finite() || !(0.0..2_958_466.).contains(&days) {
                days.to_string()
            } else if d.is_duration() || days < 1. {
                let sec = (days * 86400.).round() as u64;
                format!("{:02}:{:02}:{:02}", sec / 3600, sec / 60 % 60, sec % 60)
            } else {
                let (y, m, d, h, min, s, ms) = d.to_ymd_hms_milli();
                let mut text = format!("{y:04}-{m:02}-{d:02}");
                if (h, min, s, ms) != (0, 0, 0, 0) {
                    text.push_str(&format!(" {h:02}:{min:02}:{s:02}"));
                }
                if ms != 0 {
                    text.push_str(&format!(".{ms:03}"));
                }
                text
            }
        } else if let Some(b) = v.get_bool() {
            if b {
                "TRUE".to_owned()
            } else {
                "FALSE".to_owned()
            }
        } else if let Some(error) = v.get_error() {
            error.to_string()
        } else {
            v.as_string().unwrap_or_default()
        };
        self.add(pos, &s)
    }

    fn add(&mut self, (row, col): (usize, usize), value: &str) -> Result<(), String> {
        if col >= 16_384 || value.len() > ITEM {
            return Err(LARGE.into());
        }
        for (line, part) in value.lines().enumerate() {
            if part.trim().is_empty() {
                continue;
            }
            self.bytes += part.len();
            if self.bytes > ITEM {
                return Err(LARGE.into());
            }
            if self.widths.len() <= col {
                self.widths.resize(col + 1, 0);
            }
            self.widths[col] = self.widths[col].max(part.chars().count());
            self.lines
                .insert((row, line, col), part.replace(['\t', '\r'], " "));
        }
        Ok(())
    }

    fn render(mut self) -> Result<String, String> {
        // GPUI places both CJK and Latin characters one cell apart.
        let mut left = 0;
        for w in &mut self.widths {
            let width = *w;
            *w = left;
            left += width + 1;
        }
        let mut output = String::new();
        let mut cursor = 0;
        let mut prev = None;
        for ((row, line, col), text) in self.lines {
            let count = match prev {
                None => line,
                Some((r, l)) if r == row => line - l,
                Some((r, _)) => row - r + line,
            };
            if count > 0 {
                cursor = 0;
            }
            let pad = self.widths[col] - cursor;
            if count + pad + text.len() > ITEM - output.len() {
                return Err(LARGE.into());
            }
            output.extend(std::iter::repeat_n('\n', count));
            output.extend(std::iter::repeat_n(' ', pad));
            output.push_str(&text);
            cursor = self.widths[col] + text.chars().count();
            prev = Some((row, line));
        }
        Ok(output)
    }
}

fn word(zip: &mut ZipArchive<Cursor<&[u8]>>) -> Result<Sheets, String> {
    let file = zip
        .by_name("word/document.xml")
        .map_err(|_| "未找到 Word 正文，请检查 DOCX 文件")?;
    let mut xml = String::new();
    file.take((8 * TOTAL + 1) as u64)
        .read_to_string(&mut xml)
        .map_err(|_| BROKEN)?;
    if xml.len() > 8 * TOTAL {
        return Err("Word 正文过大，请先拆分文件".into());
    }
    let options = roxmltree::ParsingOptions {
        nodes_limit: 250_000,
        ..Default::default()
    };
    let document = roxmltree::Document::parse_with_options(&xml, options)
        .map_err(|_| "Word 正文 XML 无效或结构过于复杂")?;
    let root = document.root_element();
    let body = root
        .children()
        .find(|n| n.has_tag_name("body"))
        .ok_or("未找到 Word 正文")?;
    let text = blocks(body, 0)?;
    if text.trim().is_empty() {
        return Err("Word 正文没有可书写的文字".into());
    }
    Ok(vec![("正文".into(), text)])
}

fn blocks(node: Node<'_, '_>, depth: usize) -> Result<String, String> {
    if depth > 32 {
        return Err("Word 嵌套层数过多".into());
    }
    let mut lines = Vec::new();
    let mut bytes = 0;
    for block in node.children().filter(Node::is_element) {
        let value = match block.tag_name().name() {
            "p" => {
                let mut s = String::new();
                let ns = block.tag_name().namespace();
                for n in block.descendants().filter(Node::is_element) {
                    if n.tag_name().namespace() != ns
                        || !matches!(
                            n.tag_name().name(),
                            "t" | "tab" | "br" | "cr" | "noBreakHyphen"
                        )
                    {
                        continue;
                    }
                    // Exclude style tab stops, deleted revisions and text boxes.
                    if n.ancestors().take_while(|a| *a != block).any(|a| {
                        matches!(
                            a.tag_name().name(),
                            "del" | "moveFrom" | "pPr" | "txbxContent"
                        )
                    }) {
                        continue;
                    }
                    s.push_str(match n.tag_name().name() {
                        "t" => n.text().unwrap_or_default(),
                        "tab" => "\t",
                        "noBreakHyphen" => "-",
                        _ => "\n",
                    });
                    if s.len() > ITEM {
                        return Err(LARGE.into());
                    }
                }
                s
            }
            "tbl" => {
                let mut grid = Grid::default();
                for (r, row) in block
                    .children()
                    .filter(|n| n.has_tag_name("tr"))
                    .enumerate()
                {
                    let mut col = 0;
                    for cell in row.children().filter(|n| n.has_tag_name("tc")) {
                        grid.add((r, col), &blocks(cell, depth + 1)?)?;
                        let span = cell
                            .children()
                            .find(|n| n.has_tag_name("tcPr"))
                            .and_then(|p| p.children().find(|n| n.has_tag_name("gridSpan")))
                            .and_then(|n| n.attributes().find(|a| a.name() == "val"))
                            .and_then(|a| a.value().parse::<u16>().ok())
                            .unwrap_or(1);
                        col += usize::from(span.max(1));
                    }
                }
                grid.render()?
            }
            "sdt" | "sdtContent" | "ins" | "customXml" | "moveTo" => blocks(block, depth + 1)?,
            _ => continue,
        };
        bytes += value.len() + usize::from(!lines.is_empty());
        if bytes > ITEM {
            return Err(LARGE.into());
        }
        lines.push(value);
    }
    Ok(lines.join("\n"))
}

// Calamine reads the legacy BIFF format eagerly. Bound its rectangular
// allocation before opening, including sheets with missing DIMENSIONS records.
fn check_xls(bytes: &[u8]) -> Result<(), String> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| BOOK)?;
    let stream = if file.is_stream("/Workbook") {
        "/Workbook"
    } else {
        "/Book"
    };
    let mut data = Vec::new();
    file.open_stream(stream)
        .map_err(|_| BOOK)?
        .take((16 * TOTAL + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| BOOK)?;
    if data.len() > 16 * TOTAL {
        return Err(LARGE.into());
    }
    fn u16_at(s: &[u8], i: usize) -> Result<usize, String> {
        let b = s.get(i..i + 2).ok_or(BOOK)?;
        Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }
    fn u32_at(s: &[u8], i: usize) -> Result<usize, String> {
        let b = s.get(i..i + 4).ok_or(BOOK)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    let mut sheets = vec![0];
    let mut budget = 1_000_000usize;
    let mut scan = 0;
    while scan < sheets.len() {
        let mut offset = sheets[scan];
        let (mut top, mut left, mut bottom, mut right) = (usize::MAX, usize::MAX, 0, 0);
        let mut declared = 0;
        loop {
            let kind = u16_at(&data, offset)?;
            let size = u16_at(&data, offset + 2)?;
            offset += 4;
            let rec = data.get(offset..offset + size).ok_or(BOOK)?;
            offset += size;
            match kind {
                0x000a => break,
                0x002f => return Err(BROKEN.into()),
                0x0085 if scan == 0 => sheets.push(u32_at(rec, 0)?),
                0x0200 if scan != 0 => {
                    let (first, end, i) = match size {
                        10 => (u16_at(rec, 0)?, u16_at(rec, 2)?, 4),
                        14 => (u32_at(rec, 0)?, u32_at(rec, 4)?, 8),
                        _ => return Err(BOOK.into()),
                    };
                    let (col, last) = (u16_at(rec, i)?, u16_at(rec, i + 2)?);
                    if first > end || end > 65_536 || col > last || last > 256 {
                        return Err(BOOK.into());
                    }
                    declared = declared.max((end - first) * (last - col));
                }
                0x0203 | 0x0204 | 0x0205 | 0x027e | 0x00fd | 0x00bd | 0x0006 if scan != 0 => {
                    let row = u16_at(rec, 0)?;
                    let col = u16_at(rec, 2)?;
                    let last = if kind == 0x00bd {
                        u16_at(rec, size - 2)?
                    } else {
                        col
                    };
                    if last < col || last >= 256 {
                        return Err(BOOK.into());
                    }
                    top = top.min(row);
                    left = left.min(col);
                    bottom = bottom.max(row + 1);
                    right = right.max(last + 1);
                }
                _ => (),
            }
        }
        let area = bottom.saturating_sub(top) * right.saturating_sub(left);
        budget = budget
            .checked_sub(area.max(declared))
            .ok_or("XLS 表格跨度过大，请另存为 XLSX 后导入")?;
        scan += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn package(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for &(path, data) in files {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn docx_preserves_runs_breaks_table_columns_and_paragraphs() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:body>
        <w:p><w:pPr><w:tabs><w:tab/></w:tabs></w:pPr>
          <w:r><w:t>图</w:t><w:t>文 &amp; 线</w:t><w:tab/><w:t>A</w:t><w:br/><w:t>B</w:t></w:r>
          <w:del><w:r><w:t>不显示</w:t></w:r></w:del></w:p>
        <w:p/>
        <w:tbl><w:tr>
          <w:tc><w:p><w:r><w:t>编号</w:t></w:r></w:p></w:tc>
          <w:tc><w:p><w:r><w:t>内容</w:t></w:r></w:p></w:tc>
        </w:tr><w:tr>
          <w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc>
          <w:tc><w:p><w:r><w:t>甲</w:t></w:r></w:p><w:p><w:r><w:t>乙</w:t></w:r></w:p></w:tc>
        </w:tr></w:tbl>
        <w:p><w:hyperlink><w:r><w:t>末尾</w:t></w:r></w:hyperlink></w:p>
        </w:body></w:document>"#;
        let bytes = package(&[
            ("word/document.xml", xml.as_bytes()),
            ("word/header.xml", b"ignored"),
        ]);
        assert_eq!(
            import(&bytes, "docx").unwrap(),
            [(
                "正文".into(),
                "图文 & 线\tA\nB\n\n编号 内容\n1  甲\n   乙\n末尾".into()
            )]
        );
    }

    fn xlsx(sheet: &str) -> Vec<u8> {
        let rels=br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
          <Relationship Id="rId1" Target="worksheets/sheet1.xml"/>
          <Relationship Id="rId2" Target="worksheets/sheet2.xml"/>
          <Relationship Id="rId3" Target="worksheets/sheet3.xml"/>
        </Relationships>"#;
        let book = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <sheets><sheet name="甲" sheetId="1" r:id="rId1"/>
          <sheet name="空" sheetId="2" r:id="rId2"/>
          <sheet name="乙" sheetId="3" r:id="rId3"/></sheets></workbook>"#;
        package(&[("xl/workbook.xml",book.as_bytes()),
            ("xl/_rels/workbook.xml.rels",rels),
            ("xl/sharedStrings.xml","<sst><si><t>名称</t></si></sst>".as_bytes()),
            ("xl/worksheets/sheet1.xml",sheet.as_bytes()),
            ("xl/worksheets/sheet2.xml",b"<worksheet><sheetData/></worksheet>"),
            ("xl/worksheets/sheet3.xml",br#"<worksheet><sheetData><row r="2"><c r="B2" t="b"><v>1</v></c></row></sheetData></worksheet>"#),
            ("xl/vbaProject.bin",b"ignored")])
    }
    #[test]
    fn excel_streams_sparse_columns_and_keeps_cached_values() {
        let file = xlsx(
            r#"<worksheet><dimension ref="A1:XFD1048576"/><sheetData>
        <row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="inlineStr"><is><t>值</t></is></c></row>
        <row r="3"><c r="A3" t="inlineStr"><is><t>A</t></is></c><c r="C3"><f>1+2</f><v>3</v></c></row>
        </sheetData></worksheet>"#,
        );
        for ext in ["xlsx", "xlsm"] {
            assert_eq!(
                import(&file, ext).unwrap(),
                [
                    ("甲".into(), "名称  值\n\nA   3".into()),
                    ("乙".into(), " TRUE".into())
                ]
            );
        }
    }

    #[test]
    fn rejects_oversized_padding_and_bad_files() {
        let file = xlsx(
            r#"<worksheet><sheetData><row><c r="A1"><v>1</v></c></row>
          <row><c r="XFD1048576"><v>2</v></c></row></sheetData></worksheet>"#,
        );
        assert!(import(&file, "xlsx").unwrap_err().contains("64 KiB"));
        for ext in ["xlsx", "xlsm", "xls", "xlsb", "docx", "doc"] {
            assert!(import(b"invalid", ext).is_err());
        }
        let doc = package(&[(
            "word/document.xml",
            b"<document><body><p/></body></document>",
        )]);
        assert!(import(&doc, "docx").is_err());
    }

    #[test]
    fn xls_biff_number_in_compound_workbook() {
        let mut stream = Vec::new();
        fn record(s: &mut Vec<u8>, kind: u16, data: &[u8]) {
            s.extend(kind.to_le_bytes());
            s.extend((data.len() as u16).to_le_bytes());
            s.extend(data);
        }
        record(&mut stream, 0x0809, &[0, 6, 5, 0]);
        record(&mut stream, 0x0085, &[25, 0, 0, 0, 0, 0, 1, 0, b'S']);
        record(&mut stream, 0x000a, &[]);
        assert_eq!(stream.len(), 25);
        record(&mut stream, 0x0809, &[0, 6, 16, 0]);
        record(
            &mut stream,
            0x0200,
            &[0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0],
        );
        let mut value = vec![0; 6];
        value.extend(12.5_f64.to_le_bytes());
        record(&mut stream, 0x0203, &value);
        record(&mut stream, 0x000a, &[]);
        stream.resize(4096, 0);
        let mut c =
            cfb::CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))
                .unwrap();
        c.create_stream("/Workbook")
            .unwrap()
            .write_all(&stream)
            .unwrap();
        let bytes = c.into_inner().into_inner();
        assert_eq!(
            import(&bytes, "xls").unwrap(),
            [("S".into(), "12.5".into())]
        );
    }

    #[test]
    fn xlsb_bundle_and_sheet() {
        let mut book = Vec::new();
        fn rec(buf: &mut Vec<u8>, kind: u8, data: &[u8]) {
            buf.push(kind);
            if kind >= 128 {
                buf.push(1);
            }
            buf.push(data.len() as u8);
            buf.extend(data);
        }
        rec(&mut book, 0x83, &[]);
        rec(&mut book, 0x8f, &[]);
        rec(
            &mut book,
            0x9c,
            &[
                0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, b'r', 0, 1, 0, 0, 0, b'S', 0,
            ],
        );
        rec(&mut book, 0x90, &[]);
        rec(&mut book, 0x84, &[]);
        let mut sheet = Vec::new();
        rec(&mut sheet, 0x81, &[]);
        rec(&mut sheet, 0x94, &[0; 16]);
        rec(&mut sheet, 0x91, &[]);
        rec(&mut sheet, 0, &[0; 17]);
        rec(
            &mut sheet,
            6,
            &[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, b'Q', 0],
        );
        rec(&mut sheet, 0x92, &[]);
        rec(&mut sheet, 0x82, &[]);
        let file=package(&[("xl/workbook.bin",&book),("xl/worksheets/sheet1.bin",&sheet),
            ("xl/_rels/workbook.bin.rels",br#"<Relationships><Relationship Id="r" Target="worksheets/sheet1.bin"/></Relationships>"#)]);
        assert_eq!(import(&file, "xlsb").unwrap(), [("S".into(), "Q".into())]);
    }
}
