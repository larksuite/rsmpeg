use rsmpeg::avfilter::{AVFilter, AVFilterGraph, AVFilterInOut};

/// FFmpeg frees each list node that it links, also when a later link
/// fails, so `parse_ptr` must not free the caller's lists again.
#[test]
fn parse_ptr_returns_a_link_error_without_freeing_the_lists_twice() {
    let graph = AVFilterGraph::new();
    let testsrc = AVFilter::get_by_name(c"testsrc2").unwrap();
    let buffersink = AVFilter::get_by_name(c"buffersink").unwrap();

    let mut src_ctx = graph
        .create_filter_context(&testsrc, c"in", Some(c"size=64x64"))
        .unwrap();
    let mut sink_ctx = graph.alloc_filter_context(&buffersink, c"out").unwrap();
    sink_ctx.init_dict(&mut None).unwrap();

    let outputs = AVFilterInOut::new(c"in", &mut src_ctx, 0);
    let inputs = AVFilterInOut::new(c"out", &mut sink_ctx, 0);

    // `anull` takes audio, so the link from the video source `in` fails
    // after the graph itself parsed and linked.
    let result = graph.parse_ptr(c"[in]anull,anullsink;nullsrc", Some(inputs), Some(outputs));
    assert!(result.is_err());
}
