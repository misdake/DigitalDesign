//! Optional host recording. Samples follow the simulated clock, never wall time.
use std::{
    io::{BufWriter, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
};

/// FFmpeg writes lossless PCM to WAV or AAC to the requested container.
pub struct Recorder(Option<(Child, BufWriter<ChildStdin>)>);
impl Recorder {
    pub fn open(path: Option<&Path>) -> Result<Self, String> {
        let Some(path) = path else {
            return Ok(Self(None));
        };
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-n",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
            "pipe:0",
        ]);
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("wav") => cmd.args(["-c:a", "pcm_s16le"]),
            Some("aac" | "m4a") => cmd.args(["-c:a", "aac", "-b:a", "160k"]),
            _ => return Err("audio output must be .wav, .aac or .m4a".into()),
        };
        if path.exists() {
            return Err(format!("audio output exists: {}", path.display()));
        }
        let mut child = cmd
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("start ffmpeg: {e}"))?;
        let pipe = BufWriter::new(child.stdin.take().unwrap());
        Ok(Self(Some((child, pipe))))
    }
    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }
    pub fn write(&mut self, frames: &[[i16; 2]]) -> Result<(), String> {
        if let Some((_, pipe)) = &mut self.0 {
            for sample in frames.iter().flatten() {
                pipe.write_all(&sample.to_le_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<(), String> {
        if let Some((mut child, mut pipe)) = self.0.take() {
            let result = pipe.flush();
            drop(pipe);
            let status = child.wait().map_err(|e| e.to_string())?;
            result.map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("audio encoder failed: {status}"));
            }
        }
        Ok(())
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some((mut child, pipe)) = self.0.take() {
            drop(pipe);
            let _ = child.wait();
        }
    }
}
