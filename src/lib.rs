//! Etcher Audio Router: send any app's sound or any mic to any speaker, with
//! its own effects, a volume mixer and presets, for Windows. Shared by the tray
//! app (Etcher.exe) and the command line (etcher-cli.exe).

pub mod applog;
pub mod arrange;
pub mod asio;
pub mod cables;
pub mod clips;
pub mod editor;
pub mod engine;
pub mod fx;
pub mod matrixmap;
pub mod matrix_import;
pub mod mcp;
pub mod midi;
pub mod miditrack;
pub mod mixer;
pub mod moveover;
pub mod own;
pub mod pool;
pub mod probe;
pub mod procs;
pub mod remote;
pub mod ringfeed;
pub mod router;
pub mod routing_graph;
pub mod routing_live;
pub mod serve;
pub mod session;
pub mod sets;
pub mod settings;
pub mod undo;
pub mod vdev;
pub mod vst2;
pub mod vst3;
pub mod wasapi;
pub mod wav;
