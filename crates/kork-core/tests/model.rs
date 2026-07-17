use std::path::PathBuf;

use kork_core::model::{LaneKind, LayoutMode, Trace};
use kork_core::query::{self, QuadOut, MERGED};
use kork_core::{parse_kineto, parquet_io};

fn example(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn load_eager() -> Trace {
    let batch = parse_kineto(&example("sdpa_eager.json"), "sdpa_eager.json").unwrap();
    Trace::from_batches(vec![batch]).unwrap()
}

#[test]
fn builds_cpu_and_gpu_lanes() {
    let trace = load_eager();
    let cpu = trace
        .lanes
        .iter()
        .filter(|l| matches!(l.kind, LaneKind::CpuThread { .. }))
        .count();
    let gpu = trace
        .lanes
        .iter()
        .filter(|l| matches!(l.kind, LaneKind::GpuStream { .. }))
        .count();
    assert!(cpu > 0, "expected CPU lanes");
    assert!(gpu > 0, "expected GPU stream lanes");
    // CPU lanes must come before GPU lanes.
    let first_gpu = trace
        .lanes
        .iter()
        .position(|l| matches!(l.kind, LaneKind::GpuStream { .. }))
        .unwrap();
    assert!(trace.lanes[..first_gpu]
        .iter()
        .all(|l| matches!(l.kind, LaneKind::CpuThread { .. })));
    assert!(trace.num_spans() > 0);
    assert!(trace.t_max > 0.0);
}

#[test]
fn depths_nest_by_containment() {
    let trace = load_eager();
    let mut nested = 0;
    for lane in &trace.lanes {
        let (lo, hi) = (lane.event_range.start as usize, lane.event_range.end as usize);
        for i in lo..hi {
            if trace.depth[i] == 0 {
                continue;
            }
            nested += 1;
            // A depth-d event must have a depth d-1 event in the same lane
            // that time-contains it (within the sweep epsilon).
            let parent = (lo..hi).any(|j| {
                trace.depth[j] == trace.depth[i] - 1
                    && trace.ts[j] <= trace.ts[i] + 0.001
                    && trace.ts[j] + trace.dur[j] + 0.001 >= trace.ts[i] + trace.dur[i]
            });
            assert!(parent, "event {i} at depth {} has no parent", trace.depth[i]);
        }
    }
    assert!(nested > 0, "expected some nested cpu_ops in the example trace");
}

#[test]
fn flows_pair_runtime_with_kernels() {
    let trace = load_eager();
    assert!(!trace.flows.is_empty(), "expected correlation flows");
    let cat = |ev: u32| {
        let details = query::event_details(&trace, ev);
        details["cat"].as_str().unwrap_or("").to_string()
    };
    for &(src, dst) in &trace.flows {
        assert_eq!(cat(src), "cuda_runtime");
        assert!(["kernel", "gpu_memcpy", "gpu_memset"].contains(&cat(dst).as_str()));
        // Kernel starts after (or with) its launch.
        assert!(trace.ts[dst as usize] >= trace.ts[src as usize] - 0.001);
    }
}

#[test]
fn by_name_mode_one_lane_per_name_sorted_by_total_dur() {
    let mut trace = load_eager();
    let unique_names = trace.names.len();
    trace.set_layout_mode(LayoutMode::ByName).unwrap();
    assert_eq!(trace.lanes.len(), unique_names);
    for pair in trace.lanes.windows(2) {
        assert!(pair[0].total_dur >= pair[1].total_dur, "lanes not sorted by total_dur");
    }
    for lane in &trace.lanes {
        assert!(matches!(lane.kind, LaneKind::Name { .. }));
    }
    // Round-trip back to ByTrack works.
    trace.set_layout_mode(LayoutMode::ByTrack).unwrap();
    assert!(trace.lanes.len() < unique_names);
}

#[test]
fn full_range_query_returns_every_event() {
    let trace = load_eager();
    let mut out = QuadOut::default();
    query::query_visible(&trace, 0.0, trace.t_max, 0.0, &mut out);
    let real = (0..out.len())
        .filter(|&q| out.meta[q * 4 + 3] != MERGED)
        .count();
    assert_eq!(real, trace.num_spans());
}

#[test]
fn zoomed_out_query_merges_small_events() {
    let trace = load_eager();
    let mut out = QuadOut::default();
    // One "pixel" = 1% of the trace: most events are sub-pixel.
    query::query_visible(&trace, 0.0, trace.t_max, trace.t_max / 100.0, &mut out);
    assert!(out.len() < trace.num_spans(), "expected merging to reduce quads");
    let merged = (0..out.len())
        .filter(|&q| out.meta[q * 4 + 3] == MERGED)
        .count();
    assert!(merged > 0, "expected merged quads at this zoom");
}

#[test]
fn hit_test_finds_event_at_midpoint() {
    let trace = load_eager();
    // Pick the longest event; its midpoint must hit-test back to itself
    // (same lane and depth).
    let i = (0..trace.num_spans())
        .max_by(|&a, &b| trace.dur[a].partial_cmp(&trace.dur[b]).unwrap())
        .unwrap();
    let mid = trace.ts[i] + trace.dur[i] / 2.0;
    let hit = query::hit_test(&trace, trace.lane_id[i], mid, trace.depth[i]);
    assert_eq!(hit, Some(i as u32));
    // Nothing lives below the deepest stack at this point.
    let miss = query::hit_test(&trace, trace.lane_id[i], mid, 60000);
    assert_eq!(miss, None);
}

#[test]
fn search_is_case_insensitive_and_sorted() {
    let trace = load_eager();
    let hits = query::search(&trace, "ATEN::");
    assert!(!hits.is_empty(), "expected aten:: ops in the example trace");
    for pair in hits.windows(2) {
        assert!(trace.ts[pair[0] as usize] <= trace.ts[pair[1] as usize]);
    }
    let name = trace.names.get(trace.name_id[hits[0] as usize]);
    assert!(name.to_lowercase().contains("aten::"));
    assert!(query::search(&trace, "").is_empty());
}

#[test]
fn event_details_includes_parsed_json_columns() {
    let trace = load_eager();
    // Find an aten op with input dims.
    let hits = query::search(&trace, "aten::");
    let with_dims = hits
        .iter()
        .map(|&h| query::event_details(&trace, h))
        .find(|d| d["input_dims_json"].is_array())
        .expect("expected an aten:: op with Input Dims");
    assert!(with_dims["name"].as_str().unwrap().starts_with("aten::"));
    assert!(with_dims["ts"].is_number());
    assert_eq!(with_dims.as_object().unwrap().len(), 30);
}

#[test]
fn steps_are_leaves_in_execution_order() {
    let trace = load_eager();
    let steps = &trace.steps;
    assert!(!steps.is_empty());
    // Sorted by ts.
    for pair in steps.event.windows(2) {
        assert!(trace.ts[pair[0] as usize] <= trace.ts[pair[1] as usize]);
    }
    // No container ops: ProfilerStep and the profiler Trace annotation are
    // parents/excluded, while leaf ops like cudaLaunchKernel must be present.
    let step_names: Vec<&str> = steps
        .event
        .iter()
        .map(|&e| trace.names.get(trace.name_id[e as usize]))
        .collect();
    assert!(!step_names.iter().any(|n| n.starts_with("ProfilerStep")));
    assert!(!step_names.iter().any(|n| n.contains("PyTorch Profiler")));
    assert!(step_names.iter().any(|n| *n == "cudaLaunchKernel"));
    assert!(step_names.iter().any(|n| n.starts_with("ampere_")));
    // Fewer steps than spans (containers dropped), but most spans survive.
    assert!(steps.len() < trace.num_spans());
    assert!(steps.len() > trace.num_spans() / 2);
}

#[test]
fn kernel_steps_have_queue_wait_and_partner() {
    let trace = load_eager();
    let steps = &trace.steps;
    let mut kernels_with_partner = 0;
    for s in 0..steps.len() {
        assert!(steps.wait[s] >= 0.0 && steps.wait[s].is_finite());
        if steps.kind[s] == 2 && steps.partner[s] != u32::MAX {
            kernels_with_partner += 1;
            let p = steps.partner[s] as usize;
            // Partnership is symmetric and pairs kernel with its launch.
            assert_eq!(steps.partner[p], s as u32);
            assert_eq!(steps.kind[p], 1);
            // Wait must equal launch-end -> kernel-start queue delay.
            let (ke, le) = (steps.event[s] as usize, steps.event[p] as usize);
            let expected = (trace.ts[ke] - (trace.ts[le] + trace.dur[le])).max(0.0);
            assert!((steps.wait[s] - expected).abs() < 1e-6);
        }
    }
    assert!(kernels_with_partner > 0, "expected kernels with launch partners");
    // The example trace has real queueing: at least one kernel waits > 1 ms.
    let max_wait = (0..steps.len())
        .filter(|&s| steps.kind[s] == 2)
        .map(|s| steps.wait[s])
        .fold(0.0f64, f64::max);
    assert!(max_wait > 1000.0, "expected >1ms queue delay, got {max_wait}");
}

#[test]
fn step_stats_and_search() {
    let trace = load_eager();
    let [p50, p95, p99, max] = query::step_duration_stats(&trace);
    assert!(p50 <= p95 && p95 <= p99 && p99 <= max);
    assert!(max > 0.0);
    let hits = query::search_steps(&trace, "CUDALAUNCH");
    assert!(!hits.is_empty());
    for &s in &hits {
        let name = trace.names.get(trace.name_id[trace.steps.event[s as usize] as usize]);
        assert!(name.to_lowercase().contains("cudalaunch"));
    }
}

#[test]
fn steps_have_sections_from_profiler_annotations() {
    let trace = load_eager();
    let steps = &trace.steps;
    // Some steps live inside ProfilerStep#N annotations.
    let section_names: Vec<&str> = (0..steps.len())
        .filter(|&s| steps.section[s] != u32::MAX)
        .map(|s| trace.names.get(steps.section[s]))
        .collect();
    assert!(!section_names.is_empty());
    assert!(section_names.iter().any(|n| n.starts_with("ProfilerStep#")));
    // Kernels inherit their launch's section.
    let inherited = (0..steps.len()).any(|s| {
        steps.kind[s] == 2
            && steps.partner[s] != u32::MAX
            && steps.section[s] == steps.section[steps.partner[s] as usize]
            && steps.section[s] != u32::MAX
    });
    assert!(inherited, "expected kernels to inherit launch sections");
}

#[test]
fn row_view_sequence_grouping_and_sorting() {
    use kork_core::view::{build_rows, SortMode, ROW_GROUP, ROW_SECTION, ROW_STEP};
    let trace = load_eager();
    let n = trace.steps.len();

    // Sequence, ungrouped: one row per step plus section headers.
    let seq = build_rows(&trace, SortMode::Sequence, false);
    let sections = seq.rows.iter().filter(|r| r.kind == ROW_SECTION).count();
    assert!(sections >= 2, "expected multiple ProfilerStep sections");
    assert_eq!(seq.rows.len(), n + sections);
    assert!(seq.rows.iter().all(|r| r.kind != ROW_GROUP));
    // Every step maps to a row that references it.
    for s in 0..n {
        let r = &seq.rows[seq.row_of_step[s] as usize];
        assert!(r.step as usize <= s && s < (r.step + r.count) as usize);
    }
    // Section headers aggregate their steps' durations.
    let sec_total: f64 = seq.rows.iter().filter(|r| r.kind == ROW_SECTION).map(|r| r.dur).sum();
    let in_section: f64 = (0..n)
        .filter(|&s| trace.steps.section[s] != u32::MAX)
        .map(|s| trace.dur[trace.steps.event[s] as usize])
        .sum();
    assert!((sec_total - in_section).abs() < 1e-6);

    // Grouped: consecutive same-name runs collapse; totals preserved.
    let grouped = build_rows(&trace, SortMode::Sequence, true);
    assert!(grouped.rows.len() < seq.rows.len());
    let g = grouped.rows.iter().find(|r| r.kind == ROW_GROUP).expect("expected a group row");
    assert!(g.count > 1);
    let step_total: f64 = (0..n).map(|s| trace.dur[trace.steps.event[s] as usize]).sum();
    let row_total: f64 = grouped.rows.iter().filter(|r| r.kind != ROW_SECTION).map(|r| r.dur).sum();
    assert!((row_total - step_total).abs() < 1e-6);

    // Duration sort: descending, no sections.
    let by_dur = build_rows(&trace, SortMode::Duration, false);
    assert_eq!(by_dur.rows.len(), n);
    for pair in by_dur.rows.windows(2) {
        assert!(pair[0].dur >= pair[1].dur);
    }
    // Wait sort: descending by wait, top row has the >1ms queue delay.
    let by_wait = build_rows(&trace, SortMode::Wait, false);
    assert!(by_wait.rows[0].wait > 1000.0);
    for pair in by_wait.rows.windows(2) {
        assert!(pair[0].wait >= pair[1].wait);
    }
    for r in by_wait.rows.iter().take(5) {
        assert_eq!(r.kind, ROW_STEP);
    }
}

#[test]
fn parquet_round_trip_builds_same_trace() {
    let batch = parse_kineto(&example("sdpa_eager.json"), "sdpa_eager.json").unwrap();
    let mut buf = Vec::new();
    parquet_io::write_parquet(&mut buf, &[batch.clone()], parquet_io::default_compression())
        .unwrap();
    let batches = parquet_io::read_parquet(bytes::Bytes::from(buf)).unwrap();
    let a = Trace::from_batches(vec![batch]).unwrap();
    let b = Trace::from_batches(batches).unwrap();
    assert_eq!(a.num_spans(), b.num_spans());
    assert_eq!(a.lanes.len(), b.lanes.len());
    assert_eq!(a.flows.len(), b.flows.len());
}

#[test]
fn perfetto_output_is_wire_valid_and_balanced() {
    let trace = load_eager();
    let bytes = kork_core::perfetto::to_perfetto(&trace);
    assert!(!bytes.is_empty());

    // Walk the protobuf wire format: the stream must be a sequence of
    // `Trace.packet` fields (tag 0x0a) with consistent lengths, containing
    // balanced BEGIN/END track events.
    let read_varint = |buf: &[u8], mut i: usize| -> (u64, usize) {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let b = buf[i];
            v |= ((b & 0x7f) as u64) << shift;
            i += 1;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        (v, i)
    };

    let (mut i, mut packets, mut begins, mut ends, mut descriptors) = (0usize, 0, 0, 0, 0);
    let mut instants = 0;
    while i < bytes.len() {
        let (tag, next) = read_varint(&bytes, i);
        assert_eq!(tag, 0x0a, "top-level field must be Trace.packet");
        let (len, body) = read_varint(&bytes, next);
        let end = body + len as usize;
        assert!(end <= bytes.len(), "packet length overruns buffer");
        packets += 1;

        // Scan packet fields for track_event (11) / track_descriptor (60).
        let mut j = body;
        while j < end {
            let (ftag, n) = read_varint(&bytes, j);
            let (field, wire) = (ftag >> 3, ftag & 7);
            match wire {
                0 => {
                    let (_, n2) = read_varint(&bytes, n);
                    j = n2;
                }
                2 => {
                    let (flen, n2) = read_varint(&bytes, n);
                    if field == 60 {
                        descriptors += 1;
                    }
                    if field == 11 {
                        // TrackEvent: first field written is type (9, varint).
                        let (etag, en) = read_varint(&bytes, n2);
                        assert_eq!(etag >> 3, 9);
                        let (ev_type, _) = read_varint(&bytes, en);
                        if ev_type == 1 {
                            begins += 1;
                        } else if ev_type == 2 {
                            ends += 1;
                        } else if ev_type == 3 {
                            instants += 1;
                        }
                    }
                    j = n2 + flen as usize;
                }
                1 => j = n + 8,
                _ => panic!("unexpected wire type {wire}"),
            }
        }
        i = end;
    }

    assert_eq!(begins, ends, "every slice BEGIN needs an END");
    // All spans plus one queue slice per waiting kernel with a known launch.
    let queue_slices = (0..trace.steps.len())
        .filter(|&s| {
            trace.steps.kind[s] == 2
                && trace.steps.wait[s] > 0.0
                && trace.steps.partner[s] != u32::MAX
        })
        .count();
    assert_eq!(begins, trace.num_spans() + queue_slices);
    assert!(queue_slices > 0, "expected derived queue slices");
    // ph=="i" markers become instants on a dedicated track.
    use arrow::array::{Array, StringArray};
    let ph_col = trace
        .batch
        .column_by_name("ph")
        .and_then(|c| c.as_any().downcast_ref::<StringArray>())
        .unwrap();
    let marker_rows = (0..trace.batch.num_rows())
        .filter(|&r| !ph_col.is_null(r) && ph_col.value(r) == "i")
        .count();
    assert_eq!(instants, marker_rows);
    assert!(instants > 0, "example trace has iteration markers");
    // Two group tracks + one per lane + one queue track per GPU lane + markers.
    let gpu_lanes = trace
        .lanes
        .iter()
        .filter(|l| matches!(l.kind, LaneKind::GpuStream { .. }))
        .count();
    assert_eq!(descriptors, 2 + trace.lanes.len() + gpu_lanes + 1);
    assert!(packets > begins + ends);
}

#[test]
fn aggregate_totals_match_step_sums() {
    let trace = load_eager();
    let agg = query::aggregate_steps(&trace);
    let rows = agg.as_array().unwrap();
    assert!(!rows.is_empty());
    let total_steps: u64 = rows.iter().map(|r| r["count"].as_u64().unwrap()).sum();
    assert_eq!(total_steps as usize, trace.steps.len());
    let agg_total: f64 = rows.iter().map(|r| r["total"].as_f64().unwrap()).sum();
    let step_total: f64 = trace.steps.event.iter().map(|&e| trace.dur[e as usize]).sum();
    assert!((agg_total - step_total).abs() < 1e-6);
    // Sorted by total desc.
    for pair in rows.windows(2) {
        assert!(pair[0]["total"].as_f64() >= pair[1]["total"].as_f64());
    }
}

#[test]
fn align_eager_vs_compile_flags_dynamo_overhead() {
    let a = load_eager();
    let batch = parse_kineto(&example("sdpa_compile.json"), "sdpa_compile.json").unwrap();
    let b = Trace::from_batches(vec![batch]).unwrap();
    let al = kork_core::align::align_steps(&a, &b);

    fn name(t: &Trace, s: usize) -> &str {
        t.names.get(t.name_id[t.steps.event[s] as usize])
    }
    // Matched pairs must have equal names, and the mapping must be symmetric.
    let mut matched = 0;
    for sa in 0..a.steps.len() {
        let sb = al.b_of_a[sa];
        if sb != u32::MAX {
            matched += 1;
            assert_eq!(name(&a, sa), name(&b, sb as usize));
            assert_eq!(al.a_of_b[sb as usize], sa as u32);
        }
    }
    // These are similar traces: most of the eager steps should match.
    assert!(
        matched * 2 > a.steps.len(),
        "only {matched}/{} steps matched",
        a.steps.len()
    );
    // torch.compile-only machinery must come out unmatched on the B side.
    let mut dynamo_unmatched = 0;
    for sb in 0..b.steps.len() {
        if name(&b, sb).contains("TorchDynamo") {
            assert_eq!(al.a_of_b[sb], u32::MAX, "TorchDynamo step matched into eager trace");
            dynamo_unmatched += 1;
        }
    }
    assert!(dynamo_unmatched > 0, "expected TorchDynamo steps in the compile trace");
    // Matching order is monotonic (it's an alignment, not a bag match).
    let mut last = -1i64;
    for sa in 0..a.steps.len() {
        let sb = al.b_of_a[sa];
        if sb != u32::MAX {
            assert!((sb as i64) > last);
            last = sb as i64;
        }
    }
}

#[test]
fn legacy_zstd_parquet_loads() {
    let batches = parquet_io::read_parquet(bytes::Bytes::from(example("traces.parquet"))).unwrap();
    let trace = Trace::from_batches(batches).unwrap();
    assert!(trace.num_spans() > 0);
    assert!(trace.lanes.len() > 1);
}
