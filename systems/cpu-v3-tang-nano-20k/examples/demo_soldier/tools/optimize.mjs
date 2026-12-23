import { MeshoptSimplifier, MeshoptClusterizer } from "meshoptimizer";
import fs from "node:fs";

await Promise.all([MeshoptSimplifier.ready, MeshoptClusterizer.ready]);
const data = JSON.parse(fs.readFileSync(0, "utf8"));
const positions = Float32Array.from(data.positions);
const attributes = Float32Array.from(data.attr);
const blocks = [];

for (const part of data.faces) {
    const source = Uint32Array.from(part);
    const triangles = Math.max(1, Math.round(data.target * source.length / data.count));
    // UV, normal and two representative deformed positions.
    const indices = 3 * triangles >= source.length ? source : MeshoptSimplifier.simplifyWithAttributes(
        source, positions, 3, attributes, 11,
        [.13, .13, .02, .02, .02, .20, .20, .20, .20, .20, .20],
        null, 3 * triangles, 1, ["Permissive", "RegularizeLight", "Prune"]
    )[0];

    const batches = [[], []];
    for (let i = 0; i < indices.length; i += 3) {
        const triangle = indices.subarray(i, i + 3);
        batches[triangle.some(j => data.keep[j]) ? 1 : 0].push(...triangle);
    }
    // Keep vertices plus packed triangle indices inside a 1 KiB slot.
    for (const [four, batch] of batches.entries()) {
        if (!batch.length) continue;
        const mesh = MeshoptClusterizer.buildMeshlets(
            Uint32Array.from(batch), positions, 3, four ? 16 : 22, four ? 24 : 48, 0
        );
        for (let i = 0; i < mesh.meshletCount; i++) {
            const m = MeshoptClusterizer.extractMeshlet(mesh, i);
            blocks.push({ width: four ? 4 : 2, ids: [...m.vertices], indices: [...m.triangles] });
        }
    }
}
console.log(JSON.stringify(blocks));
