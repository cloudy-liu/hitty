//! Serve XdndSelection on a separate connection. GPUI keeps the implicit
//! button grab, so the source must not consume events from GPUI's XCB queue.
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

mod position;
use position::Positions;

x11rb::atom_manager! {
    Atoms: AtomCookies {
        XdndAware, XdndProxy, XdndSelection, XdndEnter, XdndPosition, XdndStatus,
        XdndLeave, XdndDrop, XdndFinished, XdndActionCopy, TARGETS,
        UriList: b"text/uri-list",
    }
}

#[derive(Clone, Default)]
pub(super) struct Source(Rc<RefCell<Weak<AtomicBool>>>);

impl Source {
    pub(super) fn cancel(&self) -> bool {
        let Some(cancelled) = self.0.borrow().upgrade() else {
            return false;
        };
        cancelled.store(true, Ordering::Relaxed);
        true
    }

    pub(super) fn start(&self, origin: Window, paths: &[PathBuf]) -> Result<()> {
        let data = super::uri_list(paths)?;
        self.cancel();
        let cancelled = Arc::new(AtomicBool::new(false));
        *self.0.borrow_mut() = Arc::downgrade(&cancelled);
        std::thread::Builder::new()
            .name("files-xdnd".into())
            .spawn(move || {
                if let Err(error) = run(origin, data.as_bytes(), cancelled) {
                    log::warn!("X11 file drag failed: {error:#}");
                }
            })?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    window: Window,
    receiver: Window,
    version: u32,
}

impl Target {
    fn send(self, conn: &RustConnection, kind: Atom, data: [u32; 5]) -> Result<()> {
        let event = ClientMessageEvent::new(32, self.window, kind, data);
        conn.send_event(false, self.receiver, EventMask::NO_EVENT, event)?;
        conn.flush()?;
        Ok(())
    }
}

fn target_at(
    conn: &RustConnection,
    atoms: &Atoms,
    root: Window,
    mut child: Window,
    x: i16,
    y: i16,
) -> Result<Option<Target>> {
    let property = |window, name, kind: Atom| -> Result<Option<u32>> {
        let reply = conn
            .get_property(false, window, name, kind, 0, 1)?
            .reply()?;
        Ok(reply.value32().and_then(|mut values| values.next()))
    };
    // Walk through window-manager frames to the client. Browsers may route
    // their XDND messages through a proxy that must point back at itself.
    while child != NONE {
        let mut receiver = child;
        if let Some(proxy) = property(child, atoms.XdndProxy, AtomEnum::WINDOW.into())?
            && proxy != NONE
            && property(proxy, atoms.XdndProxy, AtomEnum::WINDOW.into())? == Some(proxy)
        {
            receiver = proxy;
        }
        if let Some(version) = property(receiver, atoms.XdndAware, AtomEnum::ATOM.into())?
            && version >= 3
        {
            return Ok(Some(Target {
                window: child,
                receiver,
                version: version.min(5),
            }));
        }
        child = conn
            .translate_coordinates(root, child, x, y)?
            .reply()?
            .child;
    }
    Ok(None)
}

fn serve(
    conn: &RustConnection,
    atoms: &Atoms,
    request: SelectionRequestEvent,
    data: &[u8],
) -> Result<()> {
    let mut property = if request.property == NONE {
        request.target
    } else {
        request.property
    };
    if request.target == atoms.TARGETS {
        conn.change_property32(
            PropMode::REPLACE,
            request.requestor,
            property,
            AtomEnum::ATOM,
            &[atoms.TARGETS, atoms.UriList],
        )?;
    } else if request.target == atoms.UriList {
        conn.change_property8(
            PropMode::REPLACE,
            request.requestor,
            property,
            atoms.UriList,
            data,
        )?;
    } else {
        property = NONE;
    }
    conn.send_event(
        false,
        request.requestor,
        EventMask::NO_EVENT,
        SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        },
    )?;
    conn.flush()?;
    Ok(())
}

fn run(origin: Window, data: &[u8], cancelled: Arc<AtomicBool>) -> Result<()> {
    let (conn, _) = x11rb::connect(None)?;
    let root = conn.get_geometry(origin)?.reply()?.root;
    let atoms = Atoms::new(&conn)?.reply()?;
    let source = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        source,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        source,
        atoms.XdndAware,
        AtomEnum::ATOM,
        &[5],
    )?;
    conn.set_selection_owner(source, atoms.XdndSelection, CURRENT_TIME)?;
    ensure!(
        conn.get_selection_owner(atoms.XdndSelection)?
            .reply()?
            .owner
            == source,
        "could not own XdndSelection"
    );
    let mut cancelled = Some(cancelled);
    let mut current: Option<Target> = None;
    let mut positions = Positions::default();
    let mut released = None;
    let mut last = None;
    let mut dropped = None;
    loop {
        while let Some(event) = conn.poll_for_event()? {
            match event {
                Event::SelectionClear(_) => return Ok(()),
                Event::SelectionRequest(request) if request.selection == atoms.XdndSelection => {
                    serve(&conn, &atoms, request, data)?;
                }
                Event::ClientMessage(message)
                    if message.window == source && message.format == 32 =>
                {
                    let fields = message.data.as_data32();
                    if current.is_some_and(|target| target.window == fields[0]) {
                        if message.type_ == atoms.XdndFinished && dropped.is_some() {
                            return Ok(());
                        }
                        if message.type_ == atoms.XdndStatus {
                            positions.acknowledge(
                                fields[1] & 1 != 0 && fields[4] == atoms.XdndActionCopy,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(deadline) = dropped {
            if Instant::now() >= deadline {
                return Ok(());
            }
        } else {
            let cancel = cancelled
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed));
            if cancel {
                if let Some(target) = current {
                    target.send(&conn, atoms.XdndLeave, [source, 0, 0, 0, 0])?;
                }
                return Ok(());
            }
            if let Some(deadline) = released {
                let Some(target) = current else { return Ok(()) };
                if positions.accepted() == Some(false) || Instant::now() >= deadline {
                    return target.send(&conn, atoms.XdndLeave, [source, 0, 0, 0, 0]);
                }
                if positions.accepted() == Some(true) {
                    target.send(&conn, atoms.XdndDrop, [source, 0, CURRENT_TIME, 0, 0])?;
                    dropped = Some(Instant::now() + Duration::from_secs(5));
                    cancelled.take();
                }
            } else {
                let pointer = conn.query_pointer(root)?.reply()?;
                let pos = (pointer.child, pointer.root_x, pointer.root_y);
                if last != Some(pos) {
                    last = Some(pos);
                    let next = target_at(&conn, &atoms, root, pos.0, pos.1, pos.2)?;
                    if current != next {
                        if let Some(old) = current {
                            old.send(&conn, atoms.XdndLeave, [source, 0, 0, 0, 0])?;
                        }
                        current = next;
                        positions = Positions::default();
                        if let Some(target) = current {
                            target.send(
                                &conn,
                                atoms.XdndEnter,
                                [source, target.version << 24, atoms.UriList, 0, 0],
                            )?;
                        }
                    }
                    if current.is_some() {
                        positions.queue(pos.1, pos.2);
                    }
                }
                if !pointer.mask.contains(KeyButMask::BUTTON1) {
                    // Freeze the release position while waiting for XdndStatus.
                    released = Some(Instant::now() + Duration::from_millis(500));
                }
            }
            if let Some(target) = current
                && let Some(xy) = positions.next_position()
            {
                target.send(
                    &conn,
                    atoms.XdndPosition,
                    [source, 0, xy, CURRENT_TIME, atoms.XdndActionCopy],
                )?;
            }
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}
