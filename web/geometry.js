// V8 FreeCAD geometry, with sharp edges split before vertex normals are computed.
// Each XYZ or index triple is stored as three delta-coded columns, low bytes first.
export function decodeGeometry(buffer) {
  const bytes = new Uint8Array(buffer);
  const view = new DataView(bytes.buffer);
  if (bytes.length < 8 || view.getUint32(0) !== 0x44445738) {
    throw new Error("模型文件格式错误");
  }
  const metaEnd = 8 + view.getUint32(4, true);
  const parts = JSON.parse(new TextDecoder().decode(bytes.subarray(8, metaEnd)));
  let offset = metaEnd;
  const result = parts.map(({ name, group, rgb, vertices, triangles, slide }) => {
    const positions = new Float32Array(vertices * 3);
    const indices = new Uint16Array(triangles * 3);
    const p = positions.length;
    const n = indices.length;
    if (offset + 3 * p + 2 * n > bytes.length) throw new Error("模型文件不完整");
    for (let axis = 0; axis < 3; ++axis) {
      let value = 0;
      for (let i = axis; i < p; i += 3, ++offset) {
        const delta = bytes[offset] | (bytes[offset + p] << 8) | (bytes[offset + 2 * p] << 16);
        value = ((value + delta) << 8) >> 8;
        positions[i] = value / 10000;
      }
    }
    offset += 2 * p;
    for (let axis = 0; axis < 3; ++axis) {
      let value = 0;
      for (let i = axis; i < n; i += 3, ++offset) {
        value = (value + bytes[offset] + (bytes[offset + n] << 8)) & 0xffff;
        indices[i] = value;
      }
    }
    offset += n;
    const item = { name, group, rgb, positions, indices };
    if (slide) item.slide = slide; // full explosion offset in the tool frame (mm)
    return item;
  });
  if (offset !== bytes.length) throw new Error("模型数据长度不符");
  return result;
}

export async function loadGeometry(url = new URL("./writer.bin", import.meta.url)) {
  const response = await fetch(url);
  if (!response.ok) throw new Error("模型加载失败 (HTTP " + response.status + ")");
  const buffer = await response.arrayBuffer();
  if (new Uint8Array(buffer)[0] !== 0x1f) return decodeGeometry(buffer);
  const stream = new Blob([buffer]).stream().pipeThrough(new DecompressionStream("gzip"));
  return decodeGeometry(await new Response(stream).arrayBuffer());
}
