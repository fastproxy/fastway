use tokio_util::{
    codec::{FramedRead, FramedWrite},
    io::{SinkWriter, StreamReader},
};

use super::BoxStream;

#[path = "../../../Shared/naive.rs"]
mod framing;
use framing::Padding;
pub(super) use framing::header;

pub(super) fn tunnel(stream: BoxStream) -> BoxStream {
    let (input, output) = tokio::io::split(stream);
    Box::new(tokio::io::join(
        StreamReader::new(FramedRead::new(input, Padding::default())),
        SinkWriter::new(FramedWrite::new(output, Padding::default())),
    ))
}
