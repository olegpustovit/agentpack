use super::present_fixture;
use crate::{desktop::App, image_worker::Images, network::ChatKey, runtime::wake_window};
use app_core::{auth::TokenStorage, gateway::Gateway};
use pxui::images::REQUEST_CAPACITY;
use pxui_host::Window;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

const PNG: &[u8] = include_bytes!("../../../app_core/tests/fixtures/512x512-rgba.png");
const IMAGES: usize = 136;
const FIRST: usize = 100;

#[derive(Default)]
pub(super) struct Sample {
    cpu: usize,
    gpu: usize,
    cache_peak: usize,
    rss_peak: i64,
}

impl Sample {
    pub(super) fn report(&self, rss: i64) -> Result<(), String> {
        let peak = self.rss_peak.max(rss);
        println!(
            "IMAGE_CACHE images={IMAGES} cpu_bytes={} gpu_texel_bytes={} cache_peak_bytes={} sampled_peak_rss_bytes={peak}",
            self.cpu, self.gpu, self.cache_peak,
        );
        if self.cache_peak > 64 * 1024 * 1024 {
            return Err("The combined decoded and GPU image cache exceeded 64 MiB".into());
        }
        Ok(())
    }
}

pub(super) fn load(app: &mut App, window: &mut Window) -> Result<(Images, Sample), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let gateway = Gateway::new(&format!("http://{address}"), "fixture", "Fixture")?;
    let mut worker = Images::new(
        gateway,
        TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        },
        wake_window(window),
    );
    let chat = ChatKey {
        node: "local".into(),
        session: "fixture-chat".into(),
    };
    let (stop, listen) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let server = scope.spawn(move || {
            let mut served = 0;
            while let Err(std::sync::mpsc::TryRecvError::Empty) = listen.try_recv() {
                match listener.accept() {
                    Ok((socket, _)) => {
                        serve(socket).map_err(|error| format!("Image fixture gateway: {error}"))?;
                        served += 1;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::park_timeout(Duration::from_millis(1));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            Ok(served)
        });
        let result = populate(&mut worker, &chat, app, window);
        drop(stop);
        let served = server
            .join()
            .map_err(|_| "Image fixture gateway panicked")??;
        let sample = result?;
        if served != IMAGES {
            return Err(format!(
                "Image fixture expected {IMAGES} GETs, served {served}"
            ));
        }
        Ok(sample)
    })
    .map(|sample| (worker, sample))
}

fn serve(mut wire: TcpStream) -> std::io::Result<()> {
    wire.set_nonblocking(false)?;
    let timeout = Some(Duration::from_secs(2));
    wire.set_read_timeout(timeout)?;
    wire.set_write_timeout(timeout)?;
    let mut input = BufReader::new(&mut wire);
    let mut line = String::new();
    input.read_line(&mut line)?;
    if !line.starts_with("GET /api/sessions/fixture-chat/blobs/") {
        return Err(std::io::Error::other("Unexpected image fixture request"));
    }
    loop {
        line.clear();
        if input.read_line(&mut line)? <= 2 {
            break;
        }
    }
    write!(
        wire,
        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        PNG.len()
    )?;
    wire.write_all(PNG)
}

fn populate(
    worker: &mut Images,
    chat: &ChatKey,
    app: &mut App,
    window: &mut Window,
) -> Result<Sample, String> {
    let mut sample = Sample::default();
    for first in (FIRST..FIRST + IMAGES).step_by(REQUEST_CAPACITY) {
        let last = first + REQUEST_CAPACITY - 1;
        let (graphics, ui, delivery) = app.image_probe();
        for id in first..=last {
            if graphics
                .images()
                .get(id, &format!("{id:064x}"), 512.0, None)
                .is_some()
            {
                return Err("The image fixture ID was already cached".into());
            }
        }
        worker.request(0, Some(chat), &[], graphics, ui).map_err(|error| format!("Image request: {error:?}"))?;
        let deadline = window.time() + 5.0;
        while !worker
            .drain(0, graphics, delivery, |_| false)
            .map_err(|error| format!("Image delivery: {error:?}"))?
        {
            if window.time() >= deadline {
                return Err("The image worker did not deliver the fixture batch".into());
            }
            window.wait(Some(deadline));
        }
        // Check every delivery. A single upload can wake the window without filling the batch.
        for id in first..=last {
            if graphics.images().get(id, "", 512.0, None).is_none() {
                return Err(format!("Missing uploaded image {id}"));
            }
        }
        let image = graphics.images().get(last, "", 512.0, None);
        sample.cpu = worker.cached_rgba_bytes;
        sample.gpu = graphics.resident_image_bytes();
        sample.cache_peak = sample.cache_peak.max(sample.cpu + sample.gpu);
        sample.rss_peak = sample
            .rss_peak
            .max(mem_sys::resident_size().ok_or("RSS is unavailable")?);
        let chat = app
            .app
            .shell_mut()
            .chat
            .as_mut()
            .ok_or("Missing fixture chat")?;
        chat.set_preview_image(image);
        chat.apply(
            app_ui::chat::Action::OpenPanel(app_ui::chat::Panel::QuickLook),
            &app.store,
        );
        present_fixture(app, window)?;
        sample.rss_peak = sample
            .rss_peak
            .max(mem_sys::resident_size().ok_or("RSS is unavailable")?);
    }
    if app.image_probe().0.images().quality(FIRST).is_some() {
        return Err("The oldest uploaded image was never evicted".into());
    }
    Ok(sample)
}
