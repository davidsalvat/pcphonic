// Strips the Quaternius "Universal Animation Library" mannequin down to what the figure uses:
// the mesh, its skeleton and the clips in KEEP. Texture coordinates go too (the figure is drawn
// with flat fills, no textures). No dependencies: a GLB is a JSON chunk and one binary chunk,
// so this rewrites both, keeping only the accessors and buffer views still referenced.
//
//   node scripts/strip-glb.mjs <in.glb> <out.glb>
//
// Fails if a kept clip is missing or the output is 3 MB or more.

import fs from "node:fs";

const KEEP = [
  "Idle_Loop",
  "Sitting_Idle_Loop",
  "Sitting_Talking_Loop",
  "Sitting_Enter",
  "Sitting_Exit",
  "Idle_Talking_Loop",
];
const DROP_ATTRIBUTES = new Set(["TEXCOORD_0", "TEXCOORD_1"]);
const MAX_BYTES = 3 * 1024 * 1024;

const [input, output] = process.argv.slice(2);
if (!input || !output) {
  console.error("usage: node scripts/strip-glb.mjs <in.glb> <out.glb>");
  process.exit(2);
}

const glb = fs.readFileSync(input);
if (glb.readUInt32LE(0) !== 0x46546c67) throw new Error("not a GLB");
let json = null;
let bin = null;
for (let at = 12; at < glb.length; ) {
  const length = glb.readUInt32LE(at);
  const type = glb.readUInt32LE(at + 4);
  const data = glb.subarray(at + 8, at + 8 + length);
  if (type === 0x4e4f534a) json = JSON.parse(data.toString("utf8"));
  else if (type === 0x004e4942) bin = data;
  at += 8 + length;
}
if (!json || !bin) throw new Error("GLB without JSON or BIN chunk");

const names = json.animations.map((a) => a.name);
const missing = KEEP.filter((k) => !names.includes(k));
if (missing.length) throw new Error(`clips missing from the model: ${missing.join(", ")}`);
json.animations = json.animations.filter((a) => KEEP.includes(a.name));

for (const mesh of json.meshes) {
  for (const prim of mesh.primitives) {
    for (const attr of Object.keys(prim.attributes)) {
      if (DROP_ATTRIBUTES.has(attr)) delete prim.attributes[attr];
    }
  }
}

// Every accessor still referenced, renumbered in order of first use.
const accessorMap = new Map();
const useAccessor = (i) => {
  if (!accessorMap.has(i)) accessorMap.set(i, accessorMap.size);
  return accessorMap.get(i);
};
for (const mesh of json.meshes) {
  for (const prim of mesh.primitives) {
    for (const attr of Object.keys(prim.attributes)) prim.attributes[attr] = useAccessor(prim.attributes[attr]);
    if (prim.indices !== undefined) prim.indices = useAccessor(prim.indices);
    if (prim.targets) throw new Error("morph targets are not handled");
  }
}
for (const skin of json.skins ?? []) {
  if (skin.inverseBindMatrices !== undefined) skin.inverseBindMatrices = useAccessor(skin.inverseBindMatrices);
}
for (const anim of json.animations) {
  for (const s of anim.samplers) {
    s.input = useAccessor(s.input);
    s.output = useAccessor(s.output);
  }
}
if (json.images?.length) throw new Error("images are not handled");

// New accessors, each with its own buffer view packed into the new binary chunk.
const oldAccessors = json.accessors;
const accessors = new Array(accessorMap.size);
const views = [];
const parts = [];
let offset = 0;
for (const [oldIndex, newIndex] of accessorMap) {
  const acc = { ...oldAccessors[oldIndex] };
  if (acc.sparse) throw new Error("sparse accessors are not handled");
  const view = json.bufferViews[acc.bufferView];
  const start = (view.byteOffset ?? 0) + (acc.byteOffset ?? 0);
  const comps = { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4, MAT2: 4, MAT3: 9, MAT4: 16 }[acc.type];
  const size = { 5120: 1, 5121: 1, 5122: 2, 5123: 2, 5125: 4, 5126: 4 }[acc.componentType];
  const element = comps * size;
  const stride = view.byteStride ?? element;
  const bytes = Buffer.alloc(acc.count * element);
  for (let i = 0; i < acc.count; i++) bin.copy(bytes, i * element, start + i * stride, start + i * stride + element);
  const newView = { buffer: 0, byteOffset: offset, byteLength: bytes.length };
  if (view.target !== undefined) newView.target = view.target;
  acc.bufferView = views.length;
  delete acc.byteOffset;
  views.push(newView);
  parts.push(bytes);
  offset += bytes.length;
  const pad = (4 - (offset % 4)) % 4;
  if (pad) {
    parts.push(Buffer.alloc(pad));
    offset += pad;
  }
  accessors[newIndex] = acc;
}
json.accessors = accessors;
json.bufferViews = views;
json.buffers = [{ byteLength: offset }];
json.asset = {
  ...json.asset,
  copyright: "CC0 1.0: Quaternius, Universal Animation Library (stripped for PCphonic)",
};

const jsonBytes = Buffer.from(JSON.stringify(json), "utf8");
const jsonPad = Buffer.alloc((4 - (jsonBytes.length % 4)) % 4, 0x20);
const binBytes = Buffer.concat(parts);
const header = Buffer.alloc(12);
const jsonHeader = Buffer.alloc(8);
const binHeader = Buffer.alloc(8);
const total = 12 + 8 + jsonBytes.length + jsonPad.length + 8 + binBytes.length;
header.writeUInt32LE(0x46546c67, 0);
header.writeUInt32LE(2, 4);
header.writeUInt32LE(total, 8);
jsonHeader.writeUInt32LE(jsonBytes.length + jsonPad.length, 0);
jsonHeader.writeUInt32LE(0x4e4f534a, 4);
binHeader.writeUInt32LE(binBytes.length, 0);
binHeader.writeUInt32LE(0x004e4942, 4);
const out = Buffer.concat([header, jsonHeader, jsonBytes, jsonPad, binHeader, binBytes]);
if (out.length >= MAX_BYTES) throw new Error(`stripped model is ${out.length} bytes, over 3 MB`);
fs.writeFileSync(output, out);
console.log(`${output}: ${out.length} bytes, clips ${KEEP.join(", ")}`);
