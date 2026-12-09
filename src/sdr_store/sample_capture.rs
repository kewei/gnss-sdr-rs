use num_complex::Complex32;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct SampleCapture {
    sender: Option<Sender<Vec<Complex32>>>,
    samples_remaining: usize,
}

impl SampleCapture {
    pub fn start(
        sample_rate_hz: f32,
        duration_seconds: f64,
        output_directory: &str,
    ) -> io::Result<Self> {
        let sample_count = (sample_rate_hz as f64 * duration_seconds).ceil() as usize;

        fs::create_dir_all(output_directory)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| io::Error::new(io::ErrorKind::Other, error))?;
        let path = PathBuf::from(output_directory).join(format!(
            "sdr_iq_{}_{:09}.cf32",
            timestamp.as_secs(),
            timestamp.subsec_nanos()
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;

        let (sender, receiver) = mpsc::channel();
        let writer_path = path.clone();
        let writer = thread::Builder::new()
            .name("sdr-sample-writer".to_string())
            .spawn(move || match write_capture(file, receiver, sample_count) {
                Ok(()) => eprintln!(
                    "Saved {sample_count} SDR IQ samples to {}",
                    writer_path.display()
                ),
                Err(error) => eprintln!(
                    "Failed to write SDR IQ capture {}: {error}",
                    writer_path.display()
                ),
            })?;
        drop(writer);

        eprintln!(
            "Capturing {sample_count} SDR IQ samples to {}",
            path.display()
        );

        Ok(Self {
            sender: Some(sender),
            samples_remaining: sample_count,
        })
    }

    pub fn write_samples(&mut self, samples: &[Complex32]) {
        let count = self.samples_remaining.min(samples.len());
        if count == 0 {
            return;
        }

        let Some(sender) = self.sender.as_ref() else {
            self.samples_remaining = 0;
            return;
        };
        let send_result = sender.send(samples[..count].to_vec());
        if let Err(error) = send_result {
            eprintln!("SDR capture writer stopped unexpectedly: {error}");
            self.sender = None;
            self.samples_remaining = 0;
            return;
        }

        self.samples_remaining -= count;
        if self.samples_remaining == 0 {
            self.sender = None;
        }
    }
}

fn write_capture(
    file: File,
    receiver: Receiver<Vec<Complex32>>,
    expected_samples: usize,
) -> io::Result<()> {
    let mut writer = BufWriter::new(file);
    let mut samples_written = 0;
    for samples in receiver {
        for sample in samples {
            writer.write_all(&sample.re.to_le_bytes())?;
            writer.write_all(&sample.im.to_le_bytes())?;
            samples_written += 1;
        }
    }

    if samples_written != expected_samples {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("expected {expected_samples} samples, wrote {samples_written}"),
        ));
    }

    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::write_capture;
    use num_complex::Complex32;
    use std::fs::{self, OpenOptions};
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn writes_interleaved_little_endian_complex_f32() {
        let unique_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("gnss-sdr-capture-{unique_id}.cf32"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let (sender, receiver) = mpsc::channel();
        sender
            .send(vec![Complex32::new(1.25, -2.5), Complex32::new(0.5, 3.0)])
            .unwrap();
        drop(sender);

        write_capture(file, receiver, 2).unwrap();

        let actual = fs::read(&path).unwrap();
        let expected = [1.25f32, -2.5, 0.5, 3.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reports_incomplete_capture() {
        let (sender, receiver) = mpsc::channel();
        sender.send(vec![Complex32::new(1.0, 0.0)]).unwrap();
        drop(sender);

        let unique_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("gnss-sdr-short-capture-{unique_id}.cf32"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let result = write_capture(file, receiver, 2);

        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        fs::remove_file(path).unwrap();
    }
}
