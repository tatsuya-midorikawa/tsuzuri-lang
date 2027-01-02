// Tsuzuri official landing page interactive logic — vanilla JavaScript, zero external libraries.
(function () {
  'use strict';

  const spec = globalThis.TSUZURI_SPEC;
  const i18n = globalThis.TSUZURI_I18N;
  if (!spec || !i18n) return;

  const STORAGE_LANG_KEY = 'tsuzuri_pages_lang';
  const STORAGE_THEME_KEY = 'tsuzuri_pages_theme';
  const PLACEHOLDER_RE = /\{\{([a-zA-Z0-9_]+)\}\}/g;
  const REPO_BLOB = 'https://github.com/tatsuya-midorikawa/tsuzuri-lang/blob/main/';

  // Real side-by-side excerpts taken directly from benchmarks/algorithm/{dijkstra,regex,deflate}.
  const ALGO_COMPARISONS = {
    dijkstra: {
      summaryKey: 'algo.dijkstra.summary',
      tsuzuri: {
        metricKey: 'tsuzuri_fp',
        path: 'benchmarks/algorithm/dijkstra/tsuzuri_fp/Dijkstra.tz',
        code: [
          'private def relax_sssp_edge :: own i64 -> own i32 -> own i32 -> own (Vec<i64> * Vec<i32> * PriorityQueue<i32, i32>) -> ref Edge -> (Vec<i64> * Vec<i32> * PriorityQueue<i32, i32>) =',
          '    \\ep_shift u d st edge ->',
          '        let (dist, prev, q) = st',
          '        let to_i = edge.dst as i64',
          '        let cur = unpack_dist ep_shift dist[to_i]',
          '        let nd = d + edge.weight',
          '        if nd < cur then',
          '            (',
          '                Vec.set to_i (pack_dist ep_shift nd) dist,',
          '                Vec.set to_i u prev,',
          '                PriorityQueue.push edge.dst nd q',
          '            )',
          '        else (dist, prev, q)',
          '',
          'private def rec sssp_loop :: ref Graph -> own i64 -> own Vec<i64> -> own Vec<i32> -> own PriorityQueue<i32, i32> -> own i64 -> (Vec<i64> * Vec<i32> * PriorityQueue<i32, i32> * i64) =',
          '    \\g ep_shift dist prev pq visited ->',
          '        match PriorityQueue.pop pq with',
          '        | (pq0, Maybe.None) -> (dist, prev, pq0, visited)',
          '        | (pq1, Maybe.Some (u, d)) ->',
          '            let ui = u as i64',
          '            if d > unpack_dist ep_shift dist[ui] then',
          '                sssp_loop g ep_shift dist prev pq1 visited',
          '            else',
          '                let beg = g.fwd_head[ui] as i64',
          '                let fin = g.fwd_head[ui + 1] as i64',
          '                let (dist2, prev2, pq2) =',
          '                    ref g.fwd_edges[beg ..< fin]',
          '                    |> Array.foldr (relax_sssp_edge ep_shift u d) (dist, prev, pq1)',
          '                sssp_loop g ep_shift dist2 prev2 pq2 (visited + 1)',
        ].join('\n'),
      },
      peers: {
        rust: {
          label: 'Rust',
          path: 'benchmarks/algorithm/dijkstra/rust/dijkstra.rs',
          code: [
            'fn sssp_core(',
            '    head: &[u32], edges: &[u64], dist: &mut [i32],',
            '    prev: &mut [i32], heap: &mut [u64], src: usize,',
            ') -> i32 {',
            '    dist.fill(DIST_INF);',
            '    dist[src] = 0;',
            '    prev[src] = -1;',
            '    heap[0] = pack_key(0, src);',
            '    let mut hlen = 1usize;',
            '    let mut visited = 0i32;',
            '',
            '    while hlen > 0 {',
            '        hlen -= 1;',
            '        let top = sift_down(heap, hlen);',
            '        let d = (top >> 32) as i32;',
            '        let u = (top & 0xffff_ffff) as usize;',
            '        if d > dist[u] { continue; }',
            '        visited += 1;',
            '        let (beg, fin) = (head[u] as usize, head[u + 1] as usize);',
            '        for &e in &edges[beg..fin] {',
            '            let to = (e & 0xffff_ffff) as usize;',
            '            let nd = d + (e >> 32) as i32;',
            '            if nd < dist[to] {',
            '                dist[to] = nd;',
            '                prev[to] = u as i32;',
            '                sift_up(heap, hlen, pack_key(nd, to));',
            '                hlen += 1;',
            '            }',
            '        }',
            '    }',
            '    visited',
            '}',
          ].join('\n'),
        },
        go: {
          label: 'Go',
          path: 'benchmarks/algorithm/dijkstra/go/dijkstra.go',
          code: [
            'func ssspCore(head []uint32, edges []uint64, dist, prev []int32, heap []uint64, src int) int32 {',
            '    for i := range dist {',
            '        dist[i] = distInf',
            '    }',
            '    dist[src] = 0',
            '    prev[src] = -1',
            '    heap[0] = packKey(0, src)',
            '    hlen := 1',
            '    var visited int32',
            '',
            '    for hlen > 0 {',
            '        hlen--',
            '        top := siftDown(heap, hlen)',
            '        d := int32(top >> 32)',
            '        u := int(uint32(top))',
            '        if d > dist[u] {',
            '            continue',
            '        }',
            '        visited++',
            '        beg, fin := head[u], head[u+1]',
            '        for _, e := range edges[beg:fin] {',
            '            to := int(uint32(e))',
            '            nd := d + int32(e>>32)',
            '            if nd < dist[to] {',
            '                dist[to] = nd',
            '                prev[to] = int32(u)',
            '                siftUp(heap, hlen, packKey(nd, to))',
            '                hlen++',
            '            }',
            '        }',
            '    }',
            '    return visited',
            '}',
          ].join('\n'),
        },
        python: {
          label: 'Python',
          path: 'benchmarks/algorithm/dijkstra/python/dijkstra.py',
          code: [
            'def _sssp_core(g: Graph, prev: list[int], src: int) -> tuple[list[int], int]:',
            '    dist = [DIST_INF] * g.num_nodes',
            '    dist[src] = 0',
            '    prev[src] = -1',
            '    shift, mask = g.shift, g.mask',
            '    fwd_adj = g.fwd_adj',
            '    hpush, hpop = heapq.heappush, heapq.heappop',
            '    heap = [src]',
            '    visited = 0',
            '',
            '    while heap:',
            '        top = hpop(heap)',
            '        d = top >> shift',
            '        u = top & mask',
            '        if d > dist[u]:',
            '            continue',
            '        visited += 1',
            '        for ew in fwd_adj[u]:',
            '            to = ew & mask',
            '            nd = d + (ew >> shift)',
            '            if nd < dist[to]:',
            '                dist[to] = nd',
            '                prev[to] = u',
            '                hpush(heap, (nd << shift) | to)',
            '    return dist, visited',
          ].join('\n'),
        },
      },
    },
    regex: {
      summaryKey: 'algo.regex.summary',
      tsuzuri: {
        metricKey: 'tsuzuri_fp',
        path: 'benchmarks/algorithm/regex/tsuzuri_fp/RegexEngine.tz',
        code: [
          'union RegexAst =',
          '    | Empty',
          '    | Byte of ubyte',
          '    | Class of CharSet',
          '    | Assert of AssertKind',
          '    | Group of i64 * RegexAst',
          '    | Concat of [RegexAst]',
          '    | Alt of [RegexAst]',
          '    | Repeat of RegexAst * i64 * Maybe<i64> * bool',
          '',
          'private pure def cs_shorthand :: own ubyte -> CharSet =',
          '    \\esc ->',
          '        let lo = esc | 32',
          '        let base =',
          '            if lo == 100 then cs_add_range 48 57 false CS_EMPTY',
          '            elif lo == 119 then',
          '                CS_EMPTY',
          '                |> cs_add_range 97 122 false',
          '                |> cs_add_range 65 90 false',
          '                |> cs_add_range 48 57 false',
          '                |> cs_with 95',
          '            elif lo == 115 then',
          '                CS_EMPTY',
          '                |> cs_with 32 |> cs_with 9 |> cs_with 10',
          '                |> cs_with 13 |> cs_with 12 |> cs_with 11',
          '            else CS_EMPTY',
          '        if esc >= 65 && esc <= 90 then cs_invert base else base',
        ].join('\n'),
      },
      peers: {
        rust: {
          label: 'Rust',
          path: 'benchmarks/algorithm/regex/rust/regex_engine.rs',
          code: [
            '#[derive(Clone)]',
            'enum Ast {',
            '    Empty,',
            '    Byte(u8),',
            '    Class(Bitmap),',
            '    Assert(u8),',
            '    Group(usize, Box<Ast>),',
            '    Concat(Vec<Ast>),',
            '    Alt(Vec<Ast>),',
            '    Repeat { sub: Box<Ast>, rmin: usize, rmax: Option<usize>, greedy: bool },',
            '}',
            '',
            'fn fill_shorthand(bm: &mut Bitmap, esc: u8) {',
            '    let mut tmp = [0u64; 4];',
            '    match esc | 32 {',
            '        b\'d\' => for c in b\'0\'..=b\'9\' { bm_set(&mut tmp, c); },',
            '        b\'w\' => {',
            '            for c in b\'a\'..=b\'z\' { bm_set(&mut tmp, c); }',
            '            for c in b\'A\'..=b\'Z\' { bm_set(&mut tmp, c); }',
            '            for c in b\'0\'..=b\'9\' { bm_set(&mut tmp, c); }',
            '            bm_set(&mut tmp, b\'_\');',
            '        }',
            '        b\'s\' => for c in [b\' \', b\'\\t\', b\'\\n\', b\'\\r\'] { bm_set(&mut tmp, c); },',
            '        _ => {}',
            '    }',
            '    if esc.is_ascii_uppercase() { bm_invert(&mut tmp); }',
            '    for i in 0..4 { bm[i] |= tmp[i]; }',
            '}',
          ].join('\n'),
        },
        go: {
          label: 'Go',
          path: 'benchmarks/algorithm/regex/go/regex_engine.go',
          code: [
            'const (',
            '    astEmpty uint8 = iota',
            '    astByte; astClass; astAssert; astConcat; astAlt; astRepeat; astGroup',
            ')',
            '',
            'func fillShorthand(bm *bitmap, esc byte) {',
            '    var tmp bitmap',
            '    switch esc | 32 {',
            '    case \'d\':',
            '        for c := byte(\'0\'); c <= \'9\'; c++ { bmSet(&tmp, c) }',
            '    case \'w\':',
            '        for c := byte(\'a\'); c <= \'z\'; c++ { bmSet(&tmp, c) }',
            '        for c := byte(\'A\'); c <= \'Z\'; c++ { bmSet(&tmp, c) }',
            '        for c := byte(\'0\'); c <= \'9\'; c++ { bmSet(&tmp, c) }',
            '        bmSet(&tmp, \'_\')',
            '    case \'s\':',
            '        for _, c := range []byte{\' \', \'\\t\', \'\\n\', \'\\r\'} { bmSet(&tmp, c) }',
            '    }',
            '    if esc >= \'A\' && esc <= \'Z\' {',
            '        bmInvert(&tmp)',
            '    }',
            '    for i := 0; i < 4; i++ {',
            '        bm[i] |= tmp[i]',
            '    }',
            '}',
          ].join('\n'),
        },
        python: {
          label: 'Python',
          path: 'benchmarks/algorithm/regex/python/regex_engine.py',
          code: [
            'OP_MATCH, OP_BYTE, OP_CLASS, OP_SPLIT, OP_JMP, OP_SAVE, OP_ASSERT = 0, 1, 2, 3, 4, 5, 6',
            'ALL_256_MASK = (1 << 256) - 1',
            '',
            'def _shorthand_mask(esc: int) -> int:',
            '    tmp = 0',
            '    lo = esc | 32',
            '    if lo == 100:',
            '        for c in range(48, 58):',
            '            tmp |= 1 << c',
            '    elif lo == 119:',
            '        for c in range(97, 123):',
            '            tmp |= 1 << c',
            '        for c in range(65, 91):',
            '            tmp |= 1 << c',
            '        for c in range(48, 58):',
            '            tmp |= 1 << c',
            '        tmp |= 1 << 95',
            '    elif lo == 115:',
            '        for c in (32, 9, 10, 13, 12, 11):',
            '            tmp |= 1 << c',
            '    if 65 <= esc <= 90:',
            '        tmp ^= ALL_256_MASK',
            '    return tmp',
          ].join('\n'),
        },
      },
    },
    deflate: {
      summaryKey: 'algo.deflate.summary',
      tsuzuri: {
        metricKey: 'tsuzuri_fp',
        path: 'benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz',
        code: [
          'private pure def rec build_huff_tree :: ref [ActiveSym] -> own i64 -> own i64 -> own HuffList -> own HuffList -> HuffTree =',
          '    \\leaves steps leaf_i front back ->',
          '        if steps <= 0 then',
          '            let (root, _, _, _) = pop_min_tree leaves leaf_i front back',
          '            root',
          '        else',
          '            let (a, li1, f1, b1) = pop_min_tree leaves leaf_i front back',
          '            let (b, li2, f2, b2) = pop_min_tree leaves li1 f1 b1',
          '            let combined = Branch (tree_weight (ref a) + tree_weight (ref b), a, b)',
          '            build_huff_tree leaves (steps - 1) li2 f2 (HCons (combined, b2))',
          '',
          'private def rec collect_bl_counts :: own i64 -> own i64 -> ref HuffTree -> own (Vec<i32> * i64) -> (Vec<i32> * i64) =',
          '    \\depth max_bits tree acc ->',
          '        match tree with',
          '        | Leaf (_, _) ->',
          '            let (counts, ovf) = acc',
          '            if depth > max_bits then',
          '                (Vec.set max_bits (counts[max_bits] + 1) counts, ovf + 1)',
          '            else',
          '                (Vec.set depth (counts[depth] + 1) counts, ovf)',
          '        | Branch (_, left, right) ->',
          '            acc',
          '            |> collect_bl_counts (depth + 1) max_bits (ref left)',
          '            |> collect_bl_counts (depth + 1) max_bits (ref right)',
        ].join('\n'),
      },
      peers: {
        rust: {
          label: 'Rust',
          path: 'benchmarks/algorithm/deflate/rust/deflate.rs',
          code: [
            'let (mut leaf_i, mut node_i) = (0usize, active);',
            'for k in 0..(active - 1) {',
            '    let internal = active + k;',
            '    let a = if leaf_i < active && (node_i >= internal || weight[leaf_i] <= weight[node_i]) {',
            '        let r = leaf_i; leaf_i += 1; r',
            '    } else { let r = node_i; node_i += 1; r };',
            '    let b = if leaf_i < active && (node_i >= internal || weight[leaf_i] <= weight[node_i]) {',
            '        let r = leaf_i; leaf_i += 1; r',
            '    } else { let r = node_i; node_i += 1; r };',
            '    weight[internal] = weight[a] + weight[b];',
            '    parent[a] = internal as u16;',
            '    parent[b] = internal as u16;',
            '}',
            'let root = 2 * active - 2;',
            'depth[root] = 0;',
            'for node in (0..root).rev() {',
            '    depth[node] = depth[parent[node] as usize] + 1;',
            '}',
            'let mut bl_count = [0i32; 16];',
            'let mut overflow = 0usize;',
            'for &d0 in &depth[..active] {',
            '    let mut d = d0 as usize;',
            '    if d > max_bits { d = max_bits; overflow += 1; }',
            '    bl_count[d] += 1;',
            '}',
          ].join('\n'),
        },
        go: {
          label: 'Go',
          path: 'benchmarks/algorithm/deflate/go/deflate.go',
          code: [
            'for k := 0; k < active-1; k++ {',
            '    internal := active + k',
            '    var a, b int',
            '    if leafI < active && (nodeI >= internal || weight[leafI] <= weight[nodeI]) {',
            '        a = leafI; leafI++',
            '    } else { a = nodeI; nodeI++ }',
            '    if leafI < active && (nodeI >= internal || weight[leafI] <= weight[nodeI]) {',
            '        b = leafI; leafI++',
            '    } else { b = nodeI; nodeI++ }',
            '    weight[internal] = weight[a] + weight[b]',
            '    parent[a] = uint16(internal)',
            '    parent[b] = uint16(internal)',
            '}',
            'root := 2*active - 2',
            'depth[root] = 0',
            'for node := root - 1; node >= 0; node-- {',
            '    depth[node] = depth[parent[node]] + 1',
            '}',
            'var blCount [16]int',
            'overflow := 0',
            'for i := 0; i < active; i++ {',
            '    d := int(depth[i])',
            '    if d > maxBits { d = maxBits; overflow++ }',
            '    blCount[d]++',
            '}',
          ].join('\n'),
        },
        python: {
          label: 'Python',
          path: 'benchmarks/algorithm/deflate/python/deflate.py',
          code: [
            'leaf_i, node_i = 0, active',
            'for k in range(active - 1):',
            '    internal = active + k',
            '    if leaf_i < active and (node_i >= internal or weight[leaf_i] <= weight[node_i]):',
            '        a = leaf_i; leaf_i += 1',
            '    else:',
            '        a = node_i; node_i += 1',
            '    if leaf_i < active and (node_i >= internal or weight[leaf_i] <= weight[node_i]):',
            '        b = leaf_i; leaf_i += 1',
            '    else:',
            '        b = node_i; node_i += 1',
            '    weight[internal] = weight[a] + weight[b]',
            '    parent[a] = internal',
            '    parent[b] = internal',
            '',
            'root = 2 * active - 2',
            'for node in range(root - 1, -1, -1):',
            '    depth[node] = depth[parent[node]] + 1',
            'bl_count = [0] * 16',
            'for i in range(active):',
            '    d = max_bits if depth[i] > max_bits else depth[i]',
            '    bl_count[d] += 1',
          ].join('\n'),
        },
      },
    },
    json: {
      summaryKey: 'algo.json.summary',
      tsuzuri: {
        metricKey: 'tsuzuri_fp',
        path: 'benchmarks/algorithm/json/tsuzuri_fp/JsonEngine.tz',
        code: [
          'private def and parse_arr_loop :: ref [ubyte] -> own i64 -> own i64 -> own Vec<Value> -> Result<(Value * i64), i64> = \\buf pos depth acc ->',
          '    Result {',
          '        let! (v, p1) = parse_value buf pos depth',
          '        let acc1 = Vec.push_owned v acc',
          '        let p2 = skip_ws buf p1',
          '        if p2 >= buf.length then return! Result.Error p2',
          '        elif buf[p2] == 93uy then return (JArr (Vec.to_array acc1), p2 + 1)',
          '        elif buf[p2] == 44uy then return! parse_arr_loop buf (p2 + 1) depth acc1',
          '        else return! Result.Error p2',
          '    }',
          'private def and parse_obj_loop :: ref [ubyte] -> own i64 -> own i64 -> own Vec<(utf8string * Value)> -> Result<(Value * i64), i64> = \\buf pos depth acc ->',
          '    Result {',
          '        let pk = skip_ws buf pos',
          '        let! (k, p1) = parse_string buf pk',
          '        let p2 = skip_ws buf p1',
          '        let! p_colon = if p2 < buf.length && buf[p2] == 58uy then Result.Ok (p2 + 1) else Result.Error p2',
          '        let! (v, p3) = parse_value buf p_colon depth',
          '        let acc1 = Vec.push_owned (k, v) acc',
          '        let p4 = skip_ws buf p3',
          '        if p4 >= buf.length then return! Result.Error p4',
          '        elif buf[p4] == 125uy then return (JObj (Vec.to_array acc1), p4 + 1)',
          '        elif buf[p4] == 44uy then return! parse_obj_loop buf (p4 + 1) depth acc1',
          '        else return! Result.Error p4',
          '    }',
          '',
          'def parse :: ref [ubyte] -> Result<Value, i64> = \\buf ->',
          '    Result {',
          '        let! (v, p1) = parse_value buf 0 0',
          '        let p2 = skip_ws buf p1',
          '        if p2 != buf.length then return! Result.Error p2 else return v',
          '    }',
        ].join('\n'),
      },
      peers: {
        rust: {
          label: 'Rust',
          path: 'benchmarks/algorithm/json/rust/json.rs',
          code: [
            'fn skip_string(&mut self) -> Result<(), ()> {',
            '    let d = self.d;',
            '    let n = d.len();',
            '    if self.pos >= n || d[self.pos] != b\'"\' { return Err(()); }',
            '    let mut p = self.pos + 1;',
            '    while p < n {',
            '        let b = d[p];',
            '        if b == b\'"\' { self.pos = p + 1; return Ok(()); }',
            '        if b < 0x20 { return Err(()); }',
            '        if b == b\'\\\\\' {',
            '            if p + 1 >= n { return Err(()); }',
            '            match d[p + 1] {',
            '                b\'"\' | b\'\\\\\' | b\'/\' | b\'b\' | b\'f\' | b\'n\' | b\'r\' | b\'t\' => p += 2,',
            '                b\'u\' => {',
            '                    let u1 = parse_hex4(d, p + 2).ok_or(())?;',
            '                    p += 6;',
            '                    if (0xd800..=0xdbff).contains(&u1) {',
            '                        if p + 6 > n || d[p] != b\'\\\\\' || d[p + 1] != b\'u\' { return Err(()); }',
            '                        let u2 = parse_hex4(d, p + 2).ok_or(())?;',
            '                        if !(0xdc00..=0xdfff).contains(&u2) { return Err(()); }',
            '                        p += 6;',
            '                    } else if (0xdc00..=0xdfff).contains(&u1) { return Err(()); }',
            '                }',
            '                _ => return Err(()),',
            '            }',
            '        } else if b < 0x80 { p += 1; }',
            '        else { let step = valid_utf8_len(d, p); if step == 0 { return Err(()); } p += step; }',
            '    }',
            '    Err(())',
            '}',
          ].join('\n'),
        },
        go: {
          label: 'Go',
          path: 'benchmarks/algorithm/json/go/json.go',
          code: [
            'func (p *parser) skipString() error {',
            '    d, n := p.d, len(p.d)',
            '    if p.pos >= n || d[p.pos] != \'"\' { return errInvalidJSON }',
            '    pos := p.pos + 1',
            '    for pos < n {',
            '        b := d[pos]',
            '        if b == \'"\' { p.pos = pos + 1; return nil }',
            '        if b < 0x20 { return errInvalidJSON }',
            '        if b == \'\\\\\' {',
            '            if pos+1 >= n { return errInvalidJSON }',
            '            switch d[pos+1] {',
            '            case \'"\', \'\\\\\', \'/\', \'b\', \'f\', \'n\', \'r\', \'t\': pos += 2',
            '            case \'u\':',
            '                u1 := parseHex4(d, pos+2)',
            '                if u1 < 0 { return errInvalidJSON }',
            '                pos += 6',
            '                if u1 >= 0xd800 && u1 <= 0xdbff {',
            '                    if pos+6 > n || d[pos] != \'\\\\\' || d[pos+1] != \'u\' { return errInvalidJSON }',
            '                    u2 := parseHex4(d, pos+2)',
            '                    if u2 < 0xdc00 || u2 > 0xdfff { return errInvalidJSON }',
            '                    pos += 6',
            '                } else if u1 >= 0xdc00 && u1 <= 0xdfff { return errInvalidJSON }',
            '            default: return errInvalidJSON',
            '            }',
            '        } else if b < 0x80 { pos++ }',
            '        else { step := validUTF8Len(d, pos); if step == 0 { return errInvalidJSON }; pos += step }',
            '    }',
            '    return errInvalidJSON',
            '}',
          ].join('\n'),
        },
        python: {
          label: 'Python',
          path: 'benchmarks/algorithm/json/python/json_engine.py',
          code: [
            'elif e == 0x75:',
            '    u1 = _parse_hex4(d, p + 2)',
            '    p += 6',
            '    if 0xD800 <= u1 <= 0xDBFF:',
            '        if p + 6 > n or d[p] != 0x5C or d[p + 1] != 0x75:',
            '            raise JsonError("sur")',
            '        u2 = _parse_hex4(d, p + 2)',
            '        if not (0xDC00 <= u2 <= 0xDFFF):',
            '            raise JsonError("sur")',
            '        p += 6',
            '        cp = 0x10000 + ((u1 - 0xD800) << 10) + (u2 - 0xDC00)',
            '        out.extend(chr(cp).encode("utf-8"))',
            '    elif 0xDC00 <= u1 <= 0xDFFF:',
            '        raise JsonError("sur")',
            '    else:',
            '        out.extend(chr(u1).encode("utf-8"))',
          ].join('\n'),
        },
      },
    },
    bptree: {
      summaryKey: 'algo.bptree.summary',
      tsuzuri: {
        metricKey: 'tsuzuri_fp',
        path: 'benchmarks/algorithm/bptree/tsuzuri_fp/BpTree.tz',
        code: [
          'private def merge_nodes :: own Node -> own i64 -> own Node -> Node = \\left sep right ->',
          '    match (left, right) with',
          '    | (Leaf (lk, lv), Leaf (rk, rv)) -> Leaf (lk |> Vec.append rk, lv |> Vec.append rv)',
          '    | (Internal (lk, lch), Internal (rk, rch)) ->',
          '        Internal (lk |> Vec.push_owned sep |> Vec.append rk, lch |> Vec.append rch)',
          '    | (a, _) -> a',
          '',
          'private def rec delete_node :: own Node -> own i64 -> (Node * bool) = \\node key ->',
          '    match node with',
          '    | Leaf (ks, vs) ->',
          '        let idx = lower_bound ks key',
          '        if idx >= Vec.len ks || ks[idx] != key then (Leaf (ks, vs), false)',
          '        else (Leaf (Vec.remove_at idx ks, Vec.remove_at idx vs), true)',
          '    | Internal (ks, chs) ->',
          '        let cidx = upper_bound ks key',
          '        let (chs1, child) = vec_take_at cidx chs',
          '        let (child1, removed) = delete_node child key',
          '        if !removed then (Internal (ks, vec_put_back cidx child1 chs1), false)',
          '        else (rebalance_child ks chs1 cidx child1, true)',
          '',
          'def remove :: own i64 -> own BpTree -> BpTree = \\key tree ->',
          '    let (root1, removed) = delete_node tree.root key',
          '    let size1 = if removed then tree.size - 1 else tree.size',
          '    match root1 with',
          '    | Internal (_, chs) when Vec.len chs == 1 ->',
          '        let (_, m) = Vec.pop chs',
          '        BpTree { root: Maybe.get m, height: tree.height - 1, size: size1 }',
          '    | other -> BpTree { root: other, height: tree.height, size: size1 }',
        ].join('\n'),
      },
      peers: {
        rust: {
          label: 'Rust',
          path: 'benchmarks/algorithm/bptree/rust/bptree.rs',
          code: [
            'fn rebalance_int(&mut self, parent: i32, cidx: usize) {',
            '    let (pnch, child_id, left_id, right_id) = {',
            '        let pn = &self.ints[parent as usize];',
            '        let left = if cidx > 0 { pn.children[cidx - 1] } else { -1 };',
            '        let right = if cidx + 1 < pn.nch { pn.children[cidx + 1] } else { -1 };',
            '        (pn.nch, pn.children[cidx], left, right)',
            '    };',
            '    if self.ints[child_id as usize].nch >= MIN_CHILDREN { return; }',
            '    if cidx > 0 && self.ints[left_id as usize].nch >= MIN_CHILDREN + 1 {',
            '        let psep = self.ints[parent as usize].keys[cidx - 1];',
            '        let (new_sep, moved_ch) = {',
            '            let ln = &mut self.ints[left_id as usize];',
            '            let ns = ln.keys[ln.nch - 2];',
            '            let mc = ln.children[ln.nch - 1];',
            '            ln.nch -= 1;',
            '            (ns, mc)',
            '        };',
            '        let ch = &mut self.ints[child_id as usize];',
            '        ch.keys.copy_within(0..ch.nch - 1, 1);',
            '        ch.children.copy_within(0..ch.nch, 1);',
            '        ch.keys[0] = psep; ch.children[0] = moved_ch; ch.nch += 1;',
            '        self.ints[parent as usize].keys[cidx - 1] = new_sep;',
            '        return;',
            '    }',
          ].join('\n'),
        },
        go: {
          label: 'Go',
          path: 'benchmarks/algorithm/bptree/go/bptree.go',
          code: [
            'func (t *BpTree) rebalanceInt(parent int32, cidx int) {',
            '    pn := &t.ints[parent]',
            '    childID := pn.children[cidx]',
            '    ch := &t.ints[childID]',
            '    if ch.nch >= minChildren { return }',
            '    if cidx > 0 && t.ints[pn.children[cidx-1]].nch >= minChildren+1 {',
            '        ln := &t.ints[pn.children[cidx-1]]',
            '        copy(ch.keys[1:ch.nch], ch.keys[:ch.nch-1])',
            '        copy(ch.children[1:ch.nch+1], ch.children[:ch.nch])',
            '        ch.keys[0] = pn.keys[cidx-1]',
            '        ch.children[0] = ln.children[ln.nch-1]',
            '        pn.keys[cidx-1] = ln.keys[ln.nch-2]',
            '        ln.nch--; ch.nch++',
            '        return',
            '    }',
            '    if cidx+1 < pn.nch && t.ints[pn.children[cidx+1]].nch >= minChildren+1 {',
            '        rn := &t.ints[pn.children[cidx+1]]',
            '        ch.keys[ch.nch-1] = pn.keys[cidx]',
            '        ch.children[ch.nch] = rn.children[0]',
            '        ch.nch++; pn.keys[cidx] = rn.keys[0]; rn.nch--',
            '        copy(rn.keys[:rn.nch-1], rn.keys[1:rn.nch])',
            '        copy(rn.children[:rn.nch], rn.children[1:rn.nch+1])',
            '        return',
            '    }',
          ].join('\n'),
        },
        python: {
          label: 'Python',
          path: 'benchmarks/algorithm/bptree/python/bptree.py',
          code: [
            'def _delete_at(self, node: int, depth: int, key: int) -> bool:',
            '    if depth == 1:',
            '        lf = self.leaves[node]',
            '        idx = bisect_left(lf.keys, key)',
            '        if idx >= len(lf.keys) or lf.keys[idx] != key:',
            '            return False',
            '        del lf.keys[idx]',
            '        del lf.vals[idx]',
            '        self.size -= 1',
            '        return True',
            '    inn = self.ints[node]',
            '    cidx = bisect_right(inn.keys, key)',
            '    if not self._delete_at(inn.children[cidx], depth - 1, key):',
            '        return False',
            '    if depth == 2:',
            '        self._rebalance_leaf(node, cidx)',
            '    else:',
            '        self._rebalance_int(node, cidx)',
            '    return True',
          ].join('\n'),
        },
      },
    },
  };

  const CODE_SAMPLES = {
    cart: {
      file: 'Main.tz',
      output: 'Total: 2970 yen  ·  ok 1 - 10% off coupon',
      titleKey: 'tour.s1.title',
      descKey: 'tour.s1.desc',
      pointKeys: ['tour.s1.p1', 'tour.s1.p2', 'tour.s1.p3'],
      code: [
        'record Item { name: string, price: i64, qty: i64 }',
        '',
        'union Coupon =',
        '    | NoCoupon',
        '    | PercentOff of i64',
        '',
        'pure def line_total :: ref Item -> i64 = \\item ->',
        '    item.price * item.qty',
        '',
        'pure def apply_coupon :: Coupon -> i64 -> i64 = \\coupon amount ->',
        '    match coupon with',
        '    | NoCoupon -> amount',
        '    | PercentOff rate -> amount * (100 - rate) / 100',
        '',
        'pure def checkout :: Coupon -> ref [Item] -> i64 = \\coupon cart ->',
        '    cart',
        '    |> Array.fold (\\sum item -> if item.qty > 0 then sum + line_total item else sum) 0',
        '    |> apply_coupon coupon',
        '',
        'def main :: unit -> i32 = \\() ->',
        '    let cart = [',
        '        Item { name: "Notebook", price: 1200, qty: 2 },',
        '        Item { name: "Pen", price: 300, qty: 3 },',
        '    ]',
        '    IO.puts $"Total: {checkout (PercentOff 10) cart} yen"',
        '    0',
        '',
        'test "10% off coupon" =',
        '    let sample = [Item { name: "Book", price: 2000, qty: 1 }]',
        '    assert (checkout (PercentOff 10) sample == 1800)',
      ].join('\n'),
    },
    json: {
      file: 'Main.tz',
      output: 'Welcome, Hana (#42)',
      titleKey: 'tour.s2.title',
      descKey: 'tour.s2.desc',
      pointKeys: ['tour.s2.p1', 'tour.s2.p2', 'tour.s2.p3'],
      code: [
        'record Member { id: i64, name: string, active: bool } deriving (Encode, Decode, Eq)',
        '',
        'pure def greet_json :: ref utf8string -> Result<string, Json.Error> = \\raw ->',
        '    let! member: Member = Json.deserialize raw',
        '    if member.active then',
        '        return $"Welcome, {member.name} (#{member.id})"',
        '    else',
        '        return $"Account #{member.id} is paused"',
        '',
        'def main :: unit -> i32 = \\() ->',
        '    let sample = Member { id: 42, name: "Hana", active: true }',
        '    match Json.serialize sample |> Result.bind (\\raw -> greet_json raw) with',
        '    | Ok msg -> IO.puts msg',
        '    | Error err -> IO.puts (str err)',
        '    0',
      ].join('\n'),
    },
    parallel: {
      file: 'Main.tz',
      output: 'Average score: 338838',
      titleKey: 'tour.s3.title',
      descKey: 'tour.s3.desc',
      pointKeys: ['tour.s3.p1', 'tour.s3.p2', 'tour.s3.p3'],
      code: [
        'pure def score :: i64 -> i64 = \\n ->',
        '    n * n + 10 * n',
        '',
        'def main :: unit -> i32 = \\() ->',
        '    let inputs = Parallel.init 1000 (\\i -> i + 1)',
        '    let scores = Parallel.map score inputs',
        '    let total = Parallel.sum scores',
        '    let ch: Channel<i64> = Channel.make 0',
        '    let tx = Channel.share ch',
        '    tzroutine {',
        '        Channel.send tx (total / 1000)',
        '    }',
        '    match Channel.recv ch with',
        '    | Some avg -> IO.puts $"Average score: {avg}"',
        '    | None -> IO.puts "no result"',
        '    0',
      ].join('\n'),
    },
    numerics: {
      file: 'Main.tz',
      output: 'Bill: $54.45, Hydration: 2/5',
      titleKey: 'tour.s4.title',
      descKey: 'tour.s4.desc',
      pointKeys: ['tour.s4.p1', 'tour.s4.p2', 'tour.s4.p3'],
      code: [
        'pure def split_bill :: fix64<2> -> i64 -> fix64<2> = \\subtotal tax_pct ->',
        '    let tax = subtotal * (tax_pct as fix64<2>) / 100.00fx',
        '    subtotal + tax',
        '',
        'pure def recipe_ratio :: r64 -> r64 -> r64 = \\flour water ->',
        '    water / (flour + water)',
        '',
        'def main :: unit -> i32 = \\() ->',
        '    let bill = split_bill 49.50fx 10',
        '    let hydration = recipe_ratio 3r 2r',
        '    IO.puts $"Bill: ${bill}, Hydration: {hydration}"',
        '    0',
      ].join('\n'),
    },
  };

  const HERO_CODE = [
    'record Item { name: string, price: i64, qty: i64 }',
    '',
    'union Coupon = | NoCoupon | PercentOff of i64',
    '',
    'pure def apply_coupon :: Coupon -> i64 -> i64 = \\coupon total ->',
    '    match coupon with',
    '    | NoCoupon -> total',
    '    | PercentOff rate -> total * (100 - rate) / 100',
    '',
    'pure def checkout :: Coupon -> ref [Item] -> i64 = \\coupon cart ->',
    '    cart',
    '    |> Array.fold (\\sum item -> sum + item.price * item.qty) 0',
    '    |> apply_coupon coupon',
    '',
    'test "10% off coupon" =',
    '    let cart = [Item { name: "Book", price: 2000, qty: 1 }]',
    '    assert (checkout (PercentOff 10) cart == 1800)',
  ].join('\n');

  // Authentic CLI outputs captured from `tsuzuri kg` on benchmarks/ai/corpus/shop.
  const KG_DEMOS = {
    show: {
      captionKey: 'kg.demoShowCaption',
      badgeKey: 'kg.demoShowBadge',
      output: [
        '$ tsuzuri kg show Shop::Money.with_tax',
        'Shop::Money.with_tax',
        'def | public | Money.tz:4:5',
        'signature: def with_tax :: i64 -> i64 -> i64',
        'params:',
        '  cents  copy  i64',
        '  percent  copy  i64',
        'result: i64',
        'effects: none',
        'sites: trap 0, alloc 0, copy 0',
        'callees (1):',
        '  Shop::Money.percent_of  Money.tz:4:63  args copy,copy',
        'callers (2):',
        '  Shop::Catalog.gross  Catalog.tz:7:41  args copy,copy',
        '  test:Shop::Money.with_tax adds the percentage  Money.tz:13:47  args copy,copy',
        'tests (8):',
        '  test:Shop::Catalog.gross includes tax  Catalog.tz:19:6',
        '  test:Shop::Catalog.price_of an unknown id is zero  Catalog.tz:23:6',
        '  test:Shop::Money.with_tax adds the percentage  Money.tz:13:6',
        '  test:Shop::Orders.line_total multiplies the gross price  Orders.tz:21:6',
        '  test:Shop::Orders.order_total adds the lines  Orders.tz:24:6',
        '  test:Shop::Orders.total_with_discount takes the percentage off  Orders.tz:27:6',
        '  test:Shop::Report.discounted shows the reduced total  Report.tz:10:6',
        '  test:Shop::Report.summary shows the order total  Report.tz:7:6',
      ].join('\n'),
    },
    callers: {
      captionKey: 'kg.demoCallersCaption',
      badgeKey: 'kg.demoCallersBadge',
      output: [
        '$ tsuzuri kg callers Shop::Money.with_tax',
        'callers of Shop::Money.with_tax (depth 1)',
        '1 Shop::Catalog.gross  Catalog.tz:7:41  args copy,copy',
        '1 test:Shop::Money.with_tax adds the percentage  Money.tz:13:47  args copy,copy',
        'summary: 2 callers, depth 1',
        '',
        '$ tsuzuri kg tests-for Shop::Money.with_tax',
        'tests for Shop::Money.with_tax',
        'test:Shop::Catalog.gross includes tax  Catalog.tz:19:6',
        'test:Shop::Catalog.price_of an unknown id is zero  Catalog.tz:23:6',
        'test:Shop::Money.with_tax adds the percentage  Money.tz:13:6',
        'test:Shop::Orders.line_total multiplies the gross price  Orders.tz:21:6',
        'test:Shop::Orders.order_total adds the lines  Orders.tz:24:6',
        'test:Shop::Orders.total_with_discount takes the percentage off  Orders.tz:27:6',
        'test:Shop::Report.discounted shows the reduced total  Report.tz:10:6',
        'test:Shop::Report.summary shows the order total  Report.tz:7:6',
        'summary: 8 tests',
      ].join('\n'),
    },
    brief: {
      captionKey: 'kg.demoBriefCaption',
      badgeKey: 'kg.demoBriefBadge',
      output: [
        '$ tsuzuri kg brief --project',
        '# shop',
        'tz-kg/1 | edition 2028 | modules 6 | nodes 52 | edges 236 | tests 16',
        'status: ok',
        'entry: Shop::Main.main',
        '',
        '## Modules',
        '- Shop::Catalog (Catalog.tz): record Item; def make, gross, position, price_of',
        '- Shop::Money (Money.tz): def percent_of, with_tax, with_discount, pad2, show',
        '- Shop::Orders (Orders.tz): record Line; def line_total, order_total, total_with_discount, fillable',
        '- Shop::Stock (Stock.tz): record Level; def available, can_fill, take',
        '- Shop::Report (Report.tz): def summary, discounted',
        '- Shop::Main (Main.tz): def main',
        '',
        '## Dependencies',
        '- Shop::Catalog -> Shop::Money',
        '- Shop::Main -> Shop::Catalog, Shop::Orders, Shop::Report, Shop::Stock',
        '- Shop::Orders -> Shop::Catalog, Shop::Money, Shop::Stock',
        '- Shop::Report -> Shop::Catalog, Shop::Money, Shop::Orders',
      ].join('\n'),
    },
  };

  const KEYWORDS = new Set([
    'record', 'union', 'pure', 'io', 'const', 'def', 'rec', 'and', 'let', 'let!', 'mut',
    'match', 'with', 'when', 'if', 'then', 'elif', 'else', 'for', 'in', 'do', 'while',
    'return', 'return!', 'ref', 'own', 'deref', 'as', 'of', 'tzroutine', 'select',
    'class', 'instance', 'deriving', 'dyn', 'using', 'namespace', 'export', 'test', 'assert', 'where', 'private',
    'fn', 'func', 'var', 'type', 'struct', 'enum', 'switch', 'case', 'range', 'continue', 'break',
  ]);

  const TYPES = new Set([
    'i8', 'i16', 'i32', 'i64', 'i128', 'i8u', 'i16u', 'i32u', 'i64u', 'i128u', 'ubyte',
    'f16', 'f32', 'f64', 'f128', 'd32', 'd64', 'd128', 'r64', 'r128',
    'fix64', 'fix128', 'bigint', 'bool', 'char', 'utf8char', 'string', 'utf8string', 'unit',
    'Result', 'Maybe', 'Channel', 'Vec', 'Map', 'Set', 'HashMap', 'HashSet', 'PriorityQueue',
    'usize', 'u8', 'u16', 'u32', 'u64', 'int', 'int32', 'uint8', 'uint16', 'uint32', 'uint64', 'byte', 'list', 'tuple',
  ]);

  const TOKEN_RE = /(\/\/[^\n]*|#[^\n]*|\$"(?:[^"\\]|\\.)*"|"(?:[^"\\]|\\.)*"|b?'(?:[^'\\]|\\.)*'|0x[0-9a-fA-F_]+u?|\b\d+(?:\.\d+)?(?:qfx\d*|fx\d*|usize|u64|u32|u16|u8|i32|uy|us|ul|uq|hf|lf|qf|hm|qm|qr|il|[ysiuqnfmr])?\b|\blet!|\breturn!|\b[A-Za-z_][A-Za-z0-9_]*\b|\|>|>>|<<|::|->|\.\.=|\.\.<)/g;

  function escapeHtml(text) {
    return text
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function highlightCode(source) {
    let html = '';
    let cursor = 0;
    for (const match of source.matchAll(TOKEN_RE)) {
      const index = match.index;
      if (index > cursor) html += escapeHtml(source.slice(cursor, index));
      const token = match[0];
      let cls = '';
      if (token.startsWith('//') || (token.startsWith('#') && !token.startsWith('#['))) cls = 'tok-cm';
      else if (token.startsWith('"') || token.startsWith('$"') || token.startsWith("'") || token.startsWith("b'")) cls = 'tok-str';
      else if (/^\d/.test(token)) cls = 'tok-num';
      else if (KEYWORDS.has(token)) cls = 'tok-kw';
      else if (TYPES.has(token)) cls = 'tok-ty';
      else if (/^[A-Z]/.test(token)) cls = 'tok-mod';
      else if (/^(?:\|>|>>|<<|::|->|\.\.=|\.\.<)$/.test(token)) cls = 'tok-op';
      html += cls ? `<span class="${cls}">${escapeHtml(token)}</span>` : escapeHtml(token);
      cursor = index + token.length;
    }
    if (cursor < source.length) html += escapeHtml(source.slice(cursor));
    return html;
  }

  function templateValues() {
    return {
      compilerVersion: spec.compilerVersion,
      tag: spec.tag,
      extensionVersion: spec.extensionVersion,
      releaseDate: spec.releaseDate,
      hostsCount: String(spec.hostsCount),
      nativeTriplesCount: String(spec.nativeTriplesCount),
      stdlibModules: String(spec.language.stdlibModules),
      stdlibFunctions: String(spec.language.stdlibPublicDefs),
      simdTypes: String(spec.language.simdTypes),
      attributes: String(spec.language.attributes),
      reservedWords: String(spec.language.reservedWords),
      benchSuiteCount: String(spec.benchmarks.suiteCount),
      benchCpu: spec.benchmarks.cpu,
      benchDate: spec.benchmarks.measuredDate,
      kgCallersTokens: String(spec.aiCost?.callersKgTokens ?? 72),
      kgCallersWinTokens: Number(spec.aiCost?.callersGrepWinTokens ?? 2046).toLocaleString('en-US'),
      kgCallersWinCalls: String(spec.aiCost?.callersGrepWinCalls ?? 3),
      kgCallersFullTokens: Number(spec.aiCost?.callersGrepFullTokens ?? 68701).toLocaleString('en-US'),
      kgCallersFullCalls: String(spec.aiCost?.callersGrepFullCalls ?? 5),
      kgCallersRatio: String(spec.aiCost?.callersReductionRatio ?? '28.4'),
      kgImpactTokens: String(spec.aiCost?.impactKgTokens ?? 84),
      kgImpactWinTokens: Number(spec.aiCost?.impactGrepWinTokens ?? 964).toLocaleString('en-US'),
      kgImpactWinCalls: String(spec.aiCost?.impactGrepWinCalls ?? 6),
      kgImpactRatio: String(spec.aiCost?.impactReductionRatio ?? '11.5'),
      kgDefTokens: String(spec.aiCost?.definitionKgTokens ?? 95),
      kgBriefTokens: String(spec.aiCost?.briefL0Tokens ?? 284),
    };
  }

  const vars = templateValues();
  let currentLang = i18n.defaultLang;
  let currentAlgo = 'dijkstra';
  let currentPeerLang = 'rust';
  let currentKgDemo = 'show';
  let currentSample = 'cart';
  let currentHost = detectPreferredHost();

  function formatTemplate(template, overrides) {
    return template.replace(PLACEHOLDER_RE, (_, key) => {
      if (overrides && Object.hasOwn(overrides, key)) return overrides[key];
      return Object.hasOwn(vars, key) ? vars[key] : '';
    });
  }

  function t(key, overrides) {
    const table = i18n.strings[currentLang] || i18n.strings[i18n.defaultLang];
    const raw = table[key] ?? i18n.strings[i18n.defaultLang][key] ?? key;
    return formatTemplate(raw, overrides);
  }

  function readStorage(key) {
    try {
      return globalThis.localStorage ? globalThis.localStorage.getItem(key) : null;
    } catch {
      // Ignore storage access errors in privacy-restricted browser modes.
      return null;
    }
  }

  function writeStorage(key, value) {
    try {
      if (globalThis.localStorage) globalThis.localStorage.setItem(key, value);
    } catch {
      // Ignore storage quota or restricted browsing mode errors.
    }
  }

  function detectInitialLang() {
    const params = new URLSearchParams(globalThis.location.search);
    const fromQuery = params.get('lang');
    if (fromQuery && i18n.supportedLangs.includes(fromQuery)) return fromQuery;
    const saved = readStorage(STORAGE_LANG_KEY);
    if (saved && i18n.supportedLangs.includes(saved)) return saved;
    return i18n.defaultLang;
  }

  function detectPreferredHost() {
    const ua = (globalThis.navigator?.userAgent || '').toLowerCase();
    const platform = (globalThis.navigator?.platform || '').toLowerCase();
    if (ua.includes('win') || platform.includes('win')) {
      return ua.includes('arm') ? 'win32-arm64' : 'win32-x64';
    }
    if (ua.includes('linux') || platform.includes('linux')) {
      return ua.includes('aarch64') || ua.includes('arm64') ? 'linux-arm64' : 'linux-x64';
    }
    return 'darwin-arm64';
  }

  function findAlgoEntry(suiteId, key) {
    const list = spec.benchmarks?.algorithms?.[suiteId];
    if (!Array.isArray(list)) return null;
    return list.find(item => item.key === key) || null;
  }

  function formatMetricSummary(entry) {
    if (!entry) return '';
    return `${entry.timeDisplay} ms · ${entry.rssDisplay} MiB · ${entry.coreSloc} ${t('ui.linesUnit')}`;
  }

  function renderAlgorithms() {
    const algo = ALGO_COMPARISONS[currentAlgo] || ALGO_COMPARISONS.dijkstra;
    const peer = algo.peers[currentPeerLang] || algo.peers.rust;

    const summaryEl = document.getElementById('algo-summary-text');
    const tzCodeEl = document.getElementById('algo-tz-code');
    const tzMetricsEl = document.getElementById('algo-tz-metrics');
    const tzLinkEl = document.getElementById('algo-tz-link');
    const peerCodeEl = document.getElementById('algo-peer-code');
    const peerMetricsEl = document.getElementById('algo-peer-metrics');
    const peerLinkEl = document.getElementById('algo-peer-link');

    if (summaryEl) summaryEl.textContent = t(algo.summaryKey);
    const suiteMeta = spec.benchmarks?.suiteMeta?.[currentAlgo];
    const metaOverrides = suiteMeta ? { benchCpu: suiteMeta.cpu, benchDate: suiteMeta.measuredDate } : null;
    for (const metaEl of document.querySelectorAll('[data-i18n="algo.tableMeta"]')) {
      metaEl.textContent = t('algo.tableMeta', metaOverrides);
    }
    if (tzCodeEl) tzCodeEl.innerHTML = highlightCode(algo.tsuzuri.code);
    if (peerCodeEl) peerCodeEl.innerHTML = highlightCode(peer.code);

    const tzEntry = findAlgoEntry(currentAlgo, algo.tsuzuri.metricKey);
    const peerEntry = findAlgoEntry(currentAlgo, currentPeerLang);
    if (tzMetricsEl) tzMetricsEl.textContent = formatMetricSummary(tzEntry);
    if (peerMetricsEl) peerMetricsEl.textContent = `${peer.label}: ${formatMetricSummary(peerEntry)}`;
    if (tzLinkEl) {
      tzLinkEl.setAttribute('href', REPO_BLOB + algo.tsuzuri.path);
      tzLinkEl.textContent = t('ui.fullSource');
    }
    if (peerLinkEl) {
      peerLinkEl.setAttribute('href', REPO_BLOB + peer.path);
      peerLinkEl.textContent = t('ui.fullSource');
    }

    for (const btn of document.querySelectorAll('[data-algo-tab]')) {
      btn.setAttribute('aria-selected', btn.getAttribute('data-algo-tab') === currentAlgo ? 'true' : 'false');
    }
    for (const btn of document.querySelectorAll('[data-peer-tab]')) {
      btn.setAttribute('aria-selected', btn.getAttribute('data-peer-tab') === currentPeerLang ? 'true' : 'false');
    }

    const tbody = document.getElementById('algo-tbody');
    const entries = spec.benchmarks?.algorithms?.[currentAlgo];
    if (!tbody || !Array.isArray(entries)) return;

    const sorted = [...entries].sort((a, b) => a.timeMs - b.timeMs);
    const nonPythonMax = Math.max(...sorted.filter(e => e.key !== 'python').map(e => e.timeMs), 1);

    tbody.innerHTML = sorted.map(entry => {
      const isTz = entry.key === 'tsuzuri' || entry.key === 'tsuzuri_fp';
      const rowCls = isTz ? ' class="bench-row-tz"' : '';
      const nameCls = isTz ? 'bench-tz' : '';
      const widthPct = Math.min(100, Math.max(6, Math.round((entry.timeMs / nonPythonMax) * 88)));
      const fillCls = isTz ? 'speed-bar-fill speed-bar-fill-tz' : 'speed-bar-fill';
      return [
        `<tr${rowCls}>`,
        `<td class="${nameCls}">${escapeHtml(entry.label)}</td>`,
        '<td class="speed-bar-cell">',
        '<div class="speed-bar-wrap">',
        `<span class="${isTz ? 'bench-tz' : 'bench-num'}" style="min-width:62px;text-align:right">${escapeHtml(entry.timeDisplay)} ms</span>`,
        `<div class="speed-bar-track" aria-hidden="true"><div class="${fillCls}" style="width:${widthPct}%"></div></div>`,
        '</div>',
        '</td>',
        `<td class="bench-num">${escapeHtml(entry.rssDisplay)} MiB</td>`,
        `<td class="bench-num">${escapeHtml(String(entry.coreSloc))}</td>`,
        '</tr>',
      ].join('');
    }).join('');
  }

  function renderKgDemo() {
    const demo = KG_DEMOS[currentKgDemo] || KG_DEMOS.show;
    const codeEl = document.getElementById('kg-demo-code');
    const captionEl = document.getElementById('kg-demo-caption');
    const badgeEl = document.getElementById('kg-demo-badge');
    if (codeEl) codeEl.textContent = demo.output;
    if (captionEl) captionEl.textContent = t(demo.captionKey);
    if (badgeEl) badgeEl.textContent = t(demo.badgeKey);
    for (const btn of document.querySelectorAll('[data-kg-tab]')) {
      btn.setAttribute('aria-selected', btn.getAttribute('data-kg-tab') === currentKgDemo ? 'true' : 'false');
    }
  }

  function renderTour() {
    const sample = CODE_SAMPLES[currentSample] || CODE_SAMPLES.cart;
    const titleEl = document.getElementById('tour-sample-title');
    const descEl = document.getElementById('tour-sample-desc');
    const listEl = document.getElementById('tour-sample-points');
    const codeEl = document.getElementById('tour-code');
    const fileEl = document.getElementById('tour-filename');
    const outEl = document.getElementById('tour-output');
    if (titleEl) titleEl.textContent = t(sample.titleKey);
    if (descEl) descEl.textContent = t(sample.descKey);
    if (fileEl) fileEl.textContent = sample.file;
    if (outEl) outEl.textContent = sample.output;
    if (codeEl) codeEl.innerHTML = highlightCode(sample.code);
    if (listEl) {
      listEl.innerHTML = '';
      for (const key of sample.pointKeys) {
        const li = document.createElement('li');
        li.textContent = t(key);
        listEl.appendChild(li);
      }
    }
    for (const btn of document.querySelectorAll('[data-sample-tab]')) {
      const selected = btn.getAttribute('data-sample-tab') === currentSample;
      btn.setAttribute('aria-selected', selected ? 'true' : 'false');
    }
  }

  function renderHostDownload() {
    const info = spec.downloads?.[currentHost] || spec.downloads?.['darwin-arm64'];
    if (!info) return;
    const fileEl = document.getElementById('dl-filename');
    const archiveLink = document.getElementById('dl-archive-link');
    const shaLink = document.getElementById('dl-sha-link');
    const quickCmd = document.getElementById('quickstart-code');
    if (fileEl) fileEl.textContent = `${info.label} — ${info.archive}`;
    if (archiveLink) archiveLink.setAttribute('href', info.archiveUrl);
    if (shaLink) shaLink.setAttribute('href', info.sha256Url);
    if (quickCmd) {
      const isWin = currentHost.startsWith('win32-');
      const extractCmd = isWin
        ? `tar.exe -xf ${info.archive}`
        : `tar -xzf ${info.archive}`;
      const binPrefix = isWin
        ? `.\\tsuzuri-${spec.compilerVersion}-${currentHost}\\bin\\tsuzuri.exe`
        : `./tsuzuri-${spec.compilerVersion}-${currentHost}/bin/tsuzuri`;
      quickCmd.textContent = [
        extractCmd,
        `${binPrefix} new hello-tsuzuri`,
        'cd hello-tsuzuri',
        `${isWin ? '..\\' + binPrefix.slice(2) : '.' + binPrefix} run Main.tz`,
        `${isWin ? '..\\' + binPrefix.slice(2) : '.' + binPrefix} build Main.tz --target wasm32 -o hello.wasm`,
      ].join('\n');
    }
    for (const btn of document.querySelectorAll('[data-host-tab]')) {
      const selected = btn.getAttribute('data-host-tab') === currentHost;
      btn.setAttribute('aria-selected', selected ? 'true' : 'false');
    }
  }

  function applyLanguage(lang, updateUrl) {
    currentLang = i18n.supportedLangs.includes(lang) ? lang : i18n.defaultLang;
    document.documentElement.setAttribute('lang', currentLang);
    document.title = t('meta.title');
    const descMeta = document.querySelector('meta[name="description"]');
    if (descMeta) descMeta.setAttribute('content', t('meta.description'));
    const ogTitleMeta = document.querySelector('meta[property="og:title"]');
    if (ogTitleMeta) ogTitleMeta.setAttribute('content', t('meta.title'));
    const ogDescMeta = document.querySelector('meta[property="og:description"]');
    if (ogDescMeta) ogDescMeta.setAttribute('content', t('meta.description'));

    for (const el of document.querySelectorAll('[data-i18n]')) {
      const key = el.getAttribute('data-i18n');
      if (key) el.textContent = t(key);
    }
    for (const el of document.querySelectorAll('[data-i18n-aria-label]')) {
      const key = el.getAttribute('data-i18n-aria-label');
      if (key) el.setAttribute('aria-label', t(key));
    }

    const select = document.getElementById('lang-select');
    if (select && select.value !== currentLang) select.value = currentLang;

    renderAlgorithms();
    renderKgDemo();
    renderTour();

    if (updateUrl) {
      writeStorage(STORAGE_LANG_KEY, currentLang);
      try {
        const url = new URL(globalThis.location.href);
        if (currentLang === i18n.defaultLang) url.searchParams.delete('lang');
        else url.searchParams.set('lang', currentLang);
        globalThis.history.replaceState(null, '', url);
      } catch {
        // Ignore history update errors on restricted file:// origins.
      }
    }
  }

  function applySpecFields() {
    const map = {
      compilerVersion: spec.compilerVersion,
      tag: spec.tag,
      extensionVersion: spec.extensionVersion,
      stdlibModules: String(spec.language.stdlibModules),
      hostsCount: String(spec.hostsCount),
      kgRatioStat: `1 / ${spec.aiCost?.callersReductionRatio ?? '29.4'}`,
    };
    for (const el of document.querySelectorAll('[data-spec]')) {
      const key = el.getAttribute('data-spec');
      if (key && Object.hasOwn(map, key)) el.textContent = map[key];
    }
    const releaseUrl = `https://github.com/tatsuya-midorikawa/tsuzuri-lang/releases/tag/${encodeURIComponent(spec.tag)}`;
    for (const el of document.querySelectorAll('[data-release-tag-link]')) {
      el.setAttribute('href', releaseUrl);
    }
  }

  function initTheme() {
    const saved = readStorage(STORAGE_THEME_KEY);
    const initial = saved === 'dark' ? 'dark' : 'light';
    document.documentElement.setAttribute('data-theme', initial);
    const btn = document.getElementById('theme-toggle');
    if (btn) {
      btn.addEventListener('click', () => {
        const current = document.documentElement.getAttribute('data-theme');
        const next = current === 'dark' ? 'light' : 'dark';
        document.documentElement.setAttribute('data-theme', next);
        writeStorage(STORAGE_THEME_KEY, next);
      });
    }
  }

  function attachCopyHandlers() {
    for (const btn of document.querySelectorAll('[data-copy-target]')) {
      btn.addEventListener('click', async () => {
        const targetId = btn.getAttribute('data-copy-target');
        const target = targetId ? document.getElementById(targetId) : null;
        if (!target || !globalThis.navigator?.clipboard) return;
        try {
          await globalThis.navigator.clipboard.writeText(target.textContent || '');
          btn.textContent = t('ui.copied');
          globalThis.setTimeout(() => {
            btn.textContent = t('ui.copy');
          }, 1600);
        } catch {
          // Ignore clipboard permission denials in non-secure local contexts.
        }
      });
    }
  }

  function init() {
    const heroCodeEl = document.getElementById('hero-code');
    if (heroCodeEl) heroCodeEl.innerHTML = highlightCode(HERO_CODE);
    for (const id of ['contrast-code-left', 'contrast-code-right']) {
      const el = document.getElementById(id);
      if (el) el.innerHTML = highlightCode(el.textContent || '');
    }

    initTheme();
    applySpecFields();
    renderHostDownload();

    const select = document.getElementById('lang-select');
    if (select) {
      select.addEventListener('change', event => {
        applyLanguage(event.target.value, true);
      });
    }

    for (const btn of document.querySelectorAll('[data-algo-tab]')) {
      btn.addEventListener('click', () => {
        const next = btn.getAttribute('data-algo-tab');
        if (next && Object.hasOwn(ALGO_COMPARISONS, next)) {
          currentAlgo = next;
          renderAlgorithms();
        }
      });
    }

    for (const btn of document.querySelectorAll('[data-peer-tab]')) {
      btn.addEventListener('click', () => {
        const next = btn.getAttribute('data-peer-tab');
        if (next) {
          currentPeerLang = next;
          renderAlgorithms();
        }
      });
    }

    for (const btn of document.querySelectorAll('[data-kg-tab]')) {
      btn.addEventListener('click', () => {
        const next = btn.getAttribute('data-kg-tab');
        if (next && Object.hasOwn(KG_DEMOS, next)) {
          currentKgDemo = next;
          renderKgDemo();
        }
      });
    }

    for (const btn of document.querySelectorAll('[data-sample-tab]')) {
      btn.addEventListener('click', () => {
        const next = btn.getAttribute('data-sample-tab');
        if (next && Object.hasOwn(CODE_SAMPLES, next)) {
          currentSample = next;
          renderTour();
        }
      });
    }

    for (const btn of document.querySelectorAll('[data-host-tab]')) {
      btn.addEventListener('click', () => {
        const next = btn.getAttribute('data-host-tab');
        if (next && spec.downloads?.[next]) {
          currentHost = next;
          renderHostDownload();
        }
      });
    }

    attachCopyHandlers();
    applyLanguage(detectInitialLang(), false);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
