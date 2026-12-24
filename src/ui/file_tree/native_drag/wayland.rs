//! Borrow GPUI's display, never open a second connection: the compositor
//! requires a button serial and origin surface belonging to the same client.
//! GPUI reads the socket. Our separate queue sees only our own proxies.
use std::{cell::RefCell, io::Write, path::PathBuf, rc::Rc, sync::Arc};

use anyhow::{Context, Result, ensure};
use raw_window_handle::{WaylandDisplayHandle, WaylandWindowHandle};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::{Backend, ObjectId},
    delegate_noop, event_created_child,
    protocol::{
        wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer,
        wl_registry, wl_seat, wl_surface::WlSurface,
    },
};

const MIME: &str = "text/uri-list";

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    press: Option<u32>,
    active: Option<wl_data_source::WlDataSource>,
}

pub(super) struct Source {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
}

impl Source {
    // The owner is the Files view on the UI thread. No worker owns the
    // borrowed display or reads events after GPUI closes it.
    pub(super) unsafe fn new(display: WaylandDisplayHandle) -> Rc<RefCell<Self>> {
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        Rc::new(RefCell::new(Self {
            connection,
            queue,
            state: State::default(),
        }))
    }

    pub(super) fn pump(&mut self) -> Result<bool> {
        self.queue.dispatch_pending(&mut self.state)?;
        self.connection.flush()?;
        Ok(self.state.active.is_some())
    }

    pub(super) fn start(&mut self, handle: WaylandWindowHandle, paths: &[PathBuf]) -> Result<()> {
        self.pump()?;
        let seat = self.state.seat.as_ref().context("no Wayland seat")?;
        let manager = self
            .state
            .manager
            .as_ref()
            .context("no Wayland data device manager")?;
        let serial = self.state.press.take().context("no active pointer press")?;
        ensure!(self.state.active.is_none(), "drag already active");
        // The caller holds the window alive while borrowing its wl_surface.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast())? };
        let surface = WlSurface::from_id(&self.connection, id)?;
        let payload: Arc<[u8]> = super::uri_list(paths)?.into_bytes().into();
        let qh = self.queue.handle();
        let source = manager.create_data_source(&qh, payload);
        source.offer(MIME.to_owned());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        let device = manager.get_data_device(seat, &qh, ());
        device.start_drag(Some(&source), &surface, None, serial);
        // The transfer belongs to the source. Keep incoming offers on GPUI's device.
        device.release();
        self.state.active = Some(source);
        self.connection.flush()?;
        Ok(())
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        this: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if version >= 5 && this.seat.is_none() => {
                    this.seat = Some(registry.bind(name, 5, qh, ()))
                }
                "wl_data_device_manager" if version >= 3 => {
                    this.manager = Some(registry.bind(name, 3, qh, ()))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        this: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) {
                this.pointer.get_or_insert_with(|| seat.get_pointer(qh, ()));
            } else if let Some(pointer) = this.pointer.take() {
                this.press = None;
                pointer.release();
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        this: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            button: 0x110,
            serial,
            state,
            ..
        } = event
        {
            this.press =
                (state == WEnum::Value(wl_pointer::ButtonState::Pressed)).then_some(serial);
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, Arc<[u8]>> for State {
    fn event(
        this: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        bytes: &Arc<[u8]>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } if mime_type == MIME => {
                let bytes = bytes.clone();
                // A slow receiver must never block the window thread.
                std::thread::spawn(move || {
                    let _ = std::fs::File::from(fd).write_all(&bytes);
                });
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                this.active = None;
                source.destroy();
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(State: ignore wl_data_offer::WlDataOffer);

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::DataOffer { id } = event {
            id.destroy();
        }
    }
    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(source) = self.state.active.take() {
            source.destroy();
        }
        if let Some(pointer) = self.state.pointer.take() {
            pointer.release();
        }
        if let Some(seat) = self.state.seat.take() {
            seat.release();
        }
    }
}
