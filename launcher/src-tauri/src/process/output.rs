use super::*;

pub(super) fn read_lines(stream: impl Read, source: &'static str, output: mpsc::Sender<Line>) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches(['\n', '\r'])
                    .to_owned();
                if output.send(Line { source, text }).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = output.send(Line {
                    source,
                    text: format!("Reading process output: {error}"),
                });
                break;
            }
        }
    }
}

pub(crate) struct Output {
    pub(super) app: AppHandle,
    pub(super) log: File,
    pub(super) status: Status,
    pub(super) history: Arc<Mutex<crate::diagnostics::History>>,
}

impl Output {
    pub(crate) fn message(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        let _ = self.app.emit("process-status", &self.status);
    }

    pub(super) fn lines(&mut self, lines: &[Line]) {
        for line in lines {
            let _ = writeln!(self.log, "[{}] {}", line.source, line.text);
        }
        let events: Vec<_> = lines.iter().map(|line| {
            crate::diagnostics::LogEvent::new(line, self.status.kind, self.status.failed)
        }).collect();
        self.history.lock().unwrap().record(&events, self.status.crash.as_ref());
        let _ = self.app.emit("process-log", &events);
    }

    pub(crate) fn note(&mut self, text: impl Into<String>) {
        self.lines(&[Line {
            source: "launcher",
            text: text.into(),
        }]);
    }
}
