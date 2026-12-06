"""Lay out static selection tables, visibility cache and range offsets in one page."""
import json
import re
import struct


TABLES = ('MAP_RANGE_SELECT_INDEX', 'MAP_CLUSTERS', 'MAP_RING_CHUNKS',
          'MAP_RING_SEGMENTS', 'MAP_ROUTE_LOCATION_CELLS', 'MAP_ROUTE_LOCATION_LISTS',
          'MAP_MATERIALS', 'MAP_PVS_QUADRANT', 'MAP_ALPHA_PITCH_THRESHOLDS')
SCRATCH = ('groups', 'mask', 'axes', 'chunks', 'pvs', 'ranges')
PAGE_WORDS = 16384
MIN_RENDER_HEAP_WORDS = 7936


def prepare(assets, source, hybrid, incremental, groups, units, scratch=None, heap=False):
    if (scratch or heap) and not hybrid:
        raise ValueError('banked render scratch requires the hybrid render stage')
    scratch = scratch or {}
    if set(scratch) - set(SCRATCH) or any(words < 0 for words in scratch.values()):
        raise ValueError('invalid render scratch layout')
    scratch_layout = {}
    words = []
    getters = []
    tables = {}
    heap_words = 0
    material_index = None
    for name in TABLES:
        pattern = r'pub static ' + name + r':\s*Buf<u16,\s*(\d+)>\s*=\s*Buf::new\(\[([^]]*)\]\);'
        match = re.search(pattern, source)
        if match is None:
            raise ValueError(f'missing selection table {name}')
        values = [int(v) for v in match[2].split(',') if v.strip()]
        if len(values) != int(match[1]) or any(not 0 <= v <= 65535 for v in values):
            raise ValueError(f'invalid selection table {name}')
        if hybrid:
            tables[name] = dict(first_word=len(words), words=len(values))
            if heap and name == 'MAP_MATERIALS' and len(values) % 4 == 0:
                rows = list(zip(*[iter(values)] * 4, strict=True))
                unique = dict.fromkeys(rows)
                if len(unique) <= 256 and 4 * len(unique) + (len(rows) + 1) // 2 < len(values):
                    ids = {row: index for index, row in enumerate(unique)}
                    indices = [ids[row] for row in rows]
                    tables[name].update(indices_word=len(words) + 4 * len(unique), unique=len(unique))
                    material_index = tables[name]['indices_word']
                    values = [word for row in unique for word in row]
                    for i in range(0, len(indices), 2):
                        high = indices[i + 1] if i + 1 < len(indices) else 0
                        values.append(indices[i] | (high << 8))
            getters.append(f'pub fn {name.lower()}()->Array<u16> {{ unsafe {{ '
                           f'Ptr::from_addr({32768 + len(words)}).as_u16_array() }} }}\n')
            words.extend(values)
            source = source[:match.start()] + source[match.end():]
        else:
            getters.append(f'pub fn {name.lower()}()->Array<u16> {{ {name}.as_array() }}\n')

    if not hybrid:
        module = ('use crate::dsl_rt::*;\n'
                  'pub fn init() {}\npub fn begin()->u16 {0}\npub fn end(saved:u16) {}\n'
                  'pub fn all()->Ptr {Ptr::from_addr(0)}\n'
                  'pub fn visible()->Ptr {Ptr::from_addr(0)}\n'
                  'pub fn fringe()->Ptr {Ptr::from_addr(0)}\n'
                  'pub fn ranges()->Ptr {Ptr::from_addr(0)}\n')
        layout = dict(bytes=0)
    else:
        prefix = (len(words) + 63) & ~63
        cache_words = groups * 7 if incremental else 0
        ranges = prefix + cache_words
        end = ranges + units * 5
        for name in SCRATCH:
            size = scratch.get(name, 0)
            if size:
                end = (end + 15) & ~15
                scratch_layout[name] = dict(first_word=end, words=size)
                end += size
        heap_base = (end + 63) & ~63 if heap else 0
        if heap:
            heap_words = PAGE_WORDS - heap_base
            if heap_words < MIN_RENDER_HEAP_WORDS:
                raise ValueError(f'static selection page leaves {heap_words * 2} bytes for the render heap; '
                                 f'need at least {MIN_RENDER_HEAP_WORDS * 2}')
            end = PAGE_WORDS
        if end > PAGE_WORDS:
            raise ValueError(f'static selection page needs {end * 2} bytes; limit is 32768')
        assets.bytes('MAP_STAGE_METADATA', struct.pack(f'<{len(words)}H', *words))
        layout = dict(bytes=32768, metadata_bytes=len(words) * 2,
                      prefix_bytes=prefix * 2, visibility_bytes=cache_words * 2,
                      ranges_bytes=units * 10, used_bytes=end * 2,
                      spare_bytes=32768-end * 2, tables=tables,
                      metadata_file='map_stage_metadata.bin')
        if scratch_layout:
            layout['scratch'] = scratch_layout
        if heap_words:
            layout['heap'] = dict(first_word=heap_base, words=heap_words)
        module = f'''//! CPU-owned selection data. The caller restores DSEG2 at each phase boundary.
use crate::dsl_rt::*;
mod boot_resources;
mod static_buffer;
mod gpu_window;
use boot_resources::*;
use static_buffer::StaticBuffer;
use gpu_window::gpu_window_asset_read;
#[static_buffer]
const STORAGE:StaticBuffer=StaticBuffer::new(32768,32768);
pub fn begin()->u16 {{
    let saved=read_dseg_page(2);
    let page=STORAGE.first_sector()>>8;
    if saved!=page {{unsafe {{write_dseg_page(2,page);}}}}
    saved
}}
pub fn end(saved:u16) {{
    if read_dseg_page(2)!=saved {{unsafe {{write_dseg_page(2,saved);}}}}
}}
pub fn init() {{
    let saved=begin();
    if !gpu_window_asset_read(unsafe {{Ptr::from_addr(32768).as_u16_array()}},
        MAP_STAGE_METADATA.first_sector,0,{len(words)}) {{halt(0x7b60);}}
    end(saved);
}}
pub fn all()->Ptr {{Ptr::from_addr({32768+prefix})}}
pub fn visible()->Ptr {{Ptr::from_addr({32768+prefix+groups})}}
pub fn fringe()->Ptr {{Ptr::from_addr({32768+prefix+groups*2})}}
pub fn ranges()->Ptr {{Ptr::from_addr({32768+ranges})}}
'''
    module += f'pub const HEAP_BASE:u16={32768 + heap_base if heap_words else 0};\n'
    module += f'pub const HEAP_WORDS:u16={heap_words};\n'
    for name in SCRATCH:
        row = scratch_layout.get(name)
        address = 32768 + row['first_word'] if row else 0
        module += f'pub fn {name}_scratch()->Ptr {{Ptr::from_addr({address})}}\n'
    if scratch_layout or heap_words:
        module += 'pub fn borrow_scratch()->u16 {begin()}\npub fn release_scratch(saved:u16) {end(saved);}\n'
    else:
        module += 'pub fn borrow_scratch()->u16 {0}\npub fn release_scratch(saved:u16) {}\n'
    (assets.output / 'map_stage.rs').write_text(module)
    if material_index is None:
        getters.append('#[inline]\npub fn map_material_offset(id:u16)->u16 {id * 4}\n')
    else:
        getters.append(f'''#[inline]
pub fn map_material_offset(id:u16)->u16 {{
    let words = unsafe {{Ptr::from_addr({32768 + material_index}).as_u16_array()}};
    let pair = words[id >> 1];
    let index = if id & 1 == 0 {{pair & 255}} else {{pair >> 8}};
    index * 4
}}
''')
    return source + ''.join(getters), layout


def read_table(folder, name):
    """Read one immutable table from either exported storage layout."""
    if name not in TABLES:
        raise ValueError(f'unknown selection table {name}')
    manifest = json.loads((folder / 'assets.json').read_text())
    stage = manifest.get('render_stage', {})
    if stage.get('bytes', 0):
        row = stage['tables'][name]
        payload = (folder / 'map_stage_metadata.bin').read_bytes()
        first, count = row['first_word'], row['words']
        if first < 0 or count < 0 or ('indices_word' not in row and (first + count) * 2 > len(payload)):
            raise ValueError(f'selection table exceeds metadata: {name}')
        if 'indices_word' in row:
            limit = row['indices_word']
            unique = row['unique']
            if limit != first + unique * 4 or limit + (count + 7) // 8 > len(payload) // 2:
                raise ValueError('map material palette exceeds metadata')
            canonical = struct.unpack_from(f'<{unique * 4}H', payload, first * 2)
            indices = payload[limit * 2:limit * 2 + count // 4]
            if any(index >= unique for index in indices):
                raise ValueError('map material index exceeds its palette')
            return [word for index in indices for word in canonical[index * 4:index * 4 + 4]]
        return list(struct.unpack_from(f'<{count}H', payload, first * 2))
    source = (folder / 'tankracer_static.rs').read_text()
    match = re.search(r'pub static ' + name + r':.*?Buf::new\(\[(.*?)\]\);', source, re.S)
    if match is None:
        raise ValueError(f'missing selection table {name}')
    return [int(v) for v in match[1].split(',') if v.strip()]
