use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, mpsc},
    time::Duration,
};

use windows::{
    Foundation::TypedEventHandler,
    Media::Audio::{
        AudioPlaybackConnection, AudioPlaybackConnectionOpenResultStatus as Status,
        AudioPlaybackConnectionState as State,
    },
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, HANDLE_FLAG_INHERIT,
            SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::Threading::{
            CREATE_NO_WINDOW, CreateEventW, CreateProcessW, EVENT_MODIFY_STATE,
            EXTENDED_STARTUPINFO_PRESENT, INFINITE, InitializeProcThreadAttributeList,
            LPPROC_THREAD_ATTRIBUTE_LIST, OpenEventW, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
            SYNCHRONIZATION_SYNCHRONIZE, SetEvent, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
    core::{Error, HSTRING, Owned, PCWSTR, PWSTR},
};

use crate::{Result, devices::DeviceId};

pub const WORKER: &str = "_hold";
const STOP: &str = "stop";
const DONE: &str = "done";
const STARTING: &str = "starting";
const READY: &str = "ready";

struct Event(OwnedHandle);

impl Event {
    fn name(id: &DeviceId, signal: &str) -> HSTRING {
        HSTRING::from(format!(r"Local\apc-rs.{id}.{signal}"))
    }

    fn create(id: &DeviceId, signal: &str) -> Result<Self> {
        let name = Self::name(id, signal);
        let handle = unsafe { CreateEventW(None, true, false, &name)? };
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let event = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        if existed {
            return Err("The device is already in use or changing state.".into());
        }
        Ok(event)
    }

    fn open(id: &DeviceId, signal: &str) -> windows::core::Result<Option<Self>> {
        let name = Self::name(id, signal);
        let access = EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE;
        match unsafe { OpenEventW(access, false, &name) } {
            Ok(handle) => Ok(Some(Self(unsafe {
                OwnedHandle::from_raw_handle(handle.0)
            }))),
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn signal(&self) -> windows::core::Result<()> {
        unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) }
    }

    fn wait(&self, milliseconds: u32) -> windows::core::Result<bool> {
        match unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), milliseconds) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(Error::from_thread()),
        }
    }
}

pub fn active(id: &DeviceId) -> Result<bool> {
    let Some(stop) = Event::open(id, STOP)? else {
        return Ok(false);
    };
    if let Some(starting) = Event::open(id, STARTING)?
        && !starting.wait(0)?
    {
        return Ok(false);
    }
    Ok(!stop.wait(0)?)
}

pub fn stop(id: &DeviceId) -> Result<bool> {
    const BUSY: &str = "The device is still connecting. Try again shortly.";
    let Some(done) = Event::open(id, DONE)? else {
        return if Event::open(id, STARTING)?.is_some() {
            Err(BUSY.into())
        } else {
            Ok(false)
        };
    };
    if let Some(stop) = Event::open(id, STOP)? {
        stop.signal()?;
    } else if !done.wait(0)? {
        return Err(BUSY.into());
    }
    if !done.wait(5_000)? {
        return Err("Timed out waiting for the audio connection to close.".into());
    }
    Ok(true)
}

fn spawn_worker(id: &DeviceId, reply: io::PipeWriter) -> Result<()> {
    let exe = HSTRING::from(env::current_exe()?.as_path());
    let mut command: Vec<u16> = format!("apc {WORKER} {id}\0").encode_utf16().collect();
    let pipe = HANDLE(reply.as_raw_handle());

    // Only inherit the reply pipe. Copies of the shell's or Cargo's pipes would delay EOF until 'off'.
    let mut bytes = 0;
    let probe = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut bytes) };
    if bytes == 0 {
        probe?;
        return Err("Windows returned an empty process attribute list.".into());
    }
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let attributes = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
    unsafe {
        InitializeProcThreadAttributeList(Some(attributes), 1, None, &mut bytes)?;
        let attributes = Owned::new(attributes);
        SetHandleInformation(pipe, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        UpdateProcThreadAttribute(
            *attributes,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(std::ptr::from_ref(&pipe).cast()),
            size_of::<HANDLE>(),
            None,
            None,
        )?;
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdOutput: pipe,
                hStdError: pipe,
                ..Default::default()
            },
            lpAttributeList: *attributes,
        };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessW(
            &exe,
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &startup.StartupInfo,
            &mut process,
        )?;
        drop(Owned::new(process.hThread));
        drop(Owned::new(process.hProcess));
    }
    Ok(())
}

pub fn start(id: &DeviceId) -> Result<()> {
    if active(id)? {
        return Ok(());
    }
    let _starting = Event::create(id, STARTING)?;
    let (reader, writer) = io::pipe()?;
    spawn_worker(id, writer)?;
    let mut reader = BufReader::new(reader);
    let mut reply = String::new();
    if reader.read_line(&mut reply)? == 0 {
        return Err("The audio worker exited before reporting its status.".into());
    }
    if reply.trim() == READY {
        return Ok(());
    }
    reader.read_to_string(&mut reply)?;
    Err(format!("Failed to start A2DP playback: {}", reply.trim()).into())
}

fn open(connection: &AudioPlaybackConnection) -> Result<()> {
    connection.StartAsync()?.join()?;
    let result = connection.OpenAsync()?.join()?;
    match result.Status()? {
        Status::Success => (),
        Status::RequestTimedOut => return Err("The connection request timed out.".into()),
        Status::DeniedBySystem => return Err("Windows denied the connection request.".into()),
        _ => return Err(Error::from_hresult(result.ExtendedError()?).into()),
    }

    // OpenAsync can succeed before Windows publishes the Opened state.
    let (tx, rx) = mpsc::channel();
    let token = connection.StateChanged(&TypedEventHandler::<AudioPlaybackConnection, _>::new(
        move |sender, _| {
            let _ = tx.send(sender.ok()?.State()?);
            Ok(())
        },
    ))?;
    let state = if connection.State()? == State::Opened {
        Ok(State::Opened)
    } else {
        rx.recv_timeout(Duration::from_secs(5))
    };
    connection.RemoveStateChanged(token)?;
    match state {
        Ok(State::Opened) => (),
        Ok(_) => return Err("The device disconnected.".into()),
        Err(_) if connection.State()? != State::Opened => {
            return Err("Timed out waiting for the A2DP connection to open.".into());
        }
        Err(_) => (),
    }
    Ok(())
}

fn play(id: &DeviceId, connection: &AudioPlaybackConnection, starting: Event) -> Result<()> {
    open(connection)?;
    let stop = Arc::new(Event::create(id, STOP)?);
    let disconnected = stop.clone();
    let token = connection.StateChanged(&TypedEventHandler::<AudioPlaybackConnection, _>::new(
        move |sender, _| {
            if sender.ok()?.State()? == State::Closed {
                disconnected.signal()?;
            }
            Ok(())
        },
    ))?;
    if connection.State()? != State::Opened || stop.wait(0)? {
        return Err("The device disconnected.".into());
    }
    starting.signal()?;
    drop(starting);
    {
        let mut reply = io::stdout().lock();
        writeln!(reply, "{READY}")?;
        reply.flush()?;
    }
    stop.wait(INFINITE)?;
    connection.RemoveStateChanged(token)?;
    Ok(())
}

pub fn hold(id: &DeviceId) -> Result<()> {
    let starting = Event::open(id, STARTING)?.ok_or("Use 'set <ID> on' to start playback.")?;
    let done = Event::create(id, DONE)?;
    let devices = crate::devices::enumerate()?;
    if !devices.radio_on {
        return Err("Turn on Bluetooth in Windows Settings first.".into());
    }
    let device = devices.into_device(id)?;
    let connection = AudioPlaybackConnection::TryCreateFromId(&device.playback_interface()?.Id()?)?;
    let result = play(id, &connection, starting);
    connection.Close()?;
    done.signal()?;
    result
}
