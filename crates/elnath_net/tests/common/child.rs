//! Child processes with a deadline. Not every binary uses every helper.
#![allow(dead_code)]
use std::{
    io::{BufRead, BufReader, Read},
    process,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const EXIT_POLL: Duration = Duration::from_millis(10);

/// A child process that is killed and reaped however its test ends.
pub struct Running(pub process::Child);

impl Running {
    pub fn spawn(command: &mut process::Command) -> Self {
        let command = command
            .stdin(process::Stdio::null())
            .stdout(process::Stdio::piped())
            .stderr(process::Stdio::piped());
        Self(command.spawn().unwrap())
    }

    pub fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Read to the end on another thread, so a full pipe cannot block the child.
pub fn drain(mut stream: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// `Command::output` with a limit. The status is None if the child was killed
/// for exceeding it.
pub fn output_within(
    command: &mut process::Command,
    limit: Duration,
) -> (Option<process::ExitStatus>, String, String) {
    let deadline = Instant::now() + limit;
    let mut child = Running::spawn(command);
    let stdout = drain(child.0.stdout.take().unwrap());
    let stderr = drain(child.0.stderr.take().unwrap());
    let status = loop {
        let status = child.0.try_wait().unwrap();
        if status.is_some() || Instant::now() >= deadline {
            break status;
        }
        thread::sleep(EXIT_POLL);
    };
    child.stop();
    (status, stdout.join().unwrap(), stderr.join().unwrap())
}

/// The first `count` lines of a child's output, or fewer if it closes its
/// output or the limit passes first. The caller still has to stop the child.
pub fn lines_within(
    stream: impl Read + Send + 'static,
    count: usize,
    limit: Duration,
) -> Vec<String> {
    let mut left = count;
    lines_until(stream, limit, |_| {
        left -= 1;
        left == 0
    })
}

/// A child's output up to the first line that is `last`, with the same limits.
pub fn lines_until(
    stream: impl Read + Send + 'static,
    limit: Duration,
    last: impl FnMut(&str) -> bool,
) -> Vec<String> {
    receive_until(&lines_of(stream), limit, last)
}

/// Every line of a child's output as it comes, read on another thread.
pub fn lines_of(stream: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, lines) = mpsc::channel();
    // Ends when the child's output does.
    thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let _ = sender.send(line);
        }
    });
    lines
}

/// The next lines up to the first that is `last`, or fewer if the output closes
/// or the limit passes first.
pub fn receive_until(
    lines: &mpsc::Receiver<String>,
    limit: Duration,
    mut last: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let deadline = Instant::now() + limit;
    let mut seen = Vec::new();
    while let Ok(line) = lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        let end = last(&line);
        seen.push(line);
        if end {
            break;
        }
    }
    seen
}
