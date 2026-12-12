use crate::bridge::BridgeController;
use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};

type Handle = *mut c_void;
const PIPE: &str = r"\\.\pipe\OpenDS.Control.v1";
const TIMEOUT: Duration = Duration::from_secs(30);
const PIPE_NOWAIT: u32 = 1;
const PIPE_ACCESS_DUPLEX: u32 = 3;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const ERROR_NO_DATA: i32 = 232;
const ERROR_PIPE_CONNECTED: i32 = 535;
const ERROR_PIPE_BUSY: i32 = 231;

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: Handle,
    inherit: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn GetNamedPipeServerProcessId(pipe: Handle, process: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn LocalFree(memory: Handle) -> Handle;
    fn CreateNamedPipeW(
        name: *const u16,
        access: u32,
        mode: u32,
        instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *mut SecurityAttributes,
    ) -> Handle;
    fn ConnectNamedPipe(pipe: Handle, overlapped: Handle) -> i32;
    fn DisconnectNamedPipe(pipe: Handle) -> i32;
    fn ReadFile(
        handle: Handle,
        buffer: Handle,
        size: u32,
        read: *mut u32,
        overlapped: Handle,
    ) -> i32;
    fn SetNamedPipeHandleState(
        pipe: Handle,
        mode: *mut u32,
        max_count: *mut u32,
        timeout: *mut u32,
    ) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        data: Handle,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: Handle, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut Handle,
        size: *mut u32,
    ) -> i32;
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn read_byte(pipe: &File) -> io::Result<u8> {
    let mut byte = 0u8;
    let mut count = 0;
    if unsafe {
        ReadFile(
            pipe.as_raw_handle(),
            (&mut byte as *mut u8).cast(),
            1,
            &mut count,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if count == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(byte)
}

fn user_security_descriptor() -> io::Result<Handle> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), 8, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        // TOKEN_USER starts with a SID pointer. Leave aligned space for the structure and SID.
        let mut data = [0usize; 32];
        let result = GetTokenInformation(
            token,
            1,
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(&data) as u32,
            &mut 0,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if result == 0 {
            return Err(error);
        }
        let mut sid = null_mut();
        if ConvertSidToStringSidW(data[0] as Handle, &mut sid) == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = (0..).find(|offset| *sid.add(*offset) == 0).unwrap();
        let user = String::from_utf16_lossy(std::slice::from_raw_parts(sid, length));
        LocalFree(sid.cast());
        let mut descriptor = null_mut();
        let dacl = wide(&format!("D:P(A;;GA;;;{user})"));
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            dacl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(descriptor)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Stop = 1,
    Quit = 2,
}

enum Exchange {
    Listening,
    Reading(Instant),
    Stopping(Command),
    Replied(Command, Instant),
}

pub struct Server {
    pipe: File,
    exchange: Exchange,
}

impl Server {
    pub fn has_request(&self) -> bool {
        matches!(self.exchange, Exchange::Stopping(_) | Exchange::Replied(..))
    }

    pub fn new() -> io::Result<Self> {
        Self::bind(PIPE)
    }

    fn bind(name: &str) -> io::Result<Self> {
        let descriptor = user_security_descriptor()?;
        let mut security = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor,
            inherit: 0,
        };
        // Duplex, first instance, remote clients rejected. Small messages use nonblocking I/O.
        let pipe = unsafe {
            CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64,
                64,
                0,
                &mut security,
            )
        };
        let error = io::Error::last_os_error();
        unsafe { LocalFree(descriptor) };
        if pipe as isize == -1 {
            return Err(error);
        }
        Ok(Self {
            pipe: unsafe { File::from_raw_handle(pipe) },
            exchange: Exchange::Listening,
        })
    }

    /// Returns true once a quit response has been collected or its client has timed out.
    pub fn poll(&mut self, controller: &mut BridgeController) -> bool {
        let pipe = self.pipe.as_raw_handle();
        if matches!(self.exchange, Exchange::Listening) {
            if unsafe { ConnectNamedPipe(pipe, null_mut()) } != 0
                || io::Error::last_os_error().raw_os_error() != Some(ERROR_PIPE_CONNECTED)
            {
                return false;
            }
            self.exchange = Exchange::Reading(Instant::now());
        }
        if let Exchange::Reading(start) = self.exchange {
            let command = match read_byte(&self.pipe) {
                Ok(request) if request == Command::Stop as u8 => Command::Stop,
                Ok(request) if request == Command::Quit as u8 => Command::Quit,
                Err(error)
                    if error.raw_os_error() == Some(ERROR_NO_DATA) && start.elapsed() < TIMEOUT =>
                {
                    return false
                }
                _ => {
                    self.disconnect();
                    return false;
                }
            };
            controller.stop();
            self.exchange = Exchange::Stopping(command);
        }
        if let Exchange::Stopping(command) = self.exchange {
            if !controller.is_idle() {
                return false;
            }
            let failed = controller
                .state
                .last_error
                .lock()
                .map_or(true, |error| error.is_some());
            let _ = self.pipe.write_all(&[u8::from(failed)]);
            self.exchange = Exchange::Replied(command, Instant::now());
        }
        if let Exchange::Replied(command, start) = self.exchange {
            // Keep the response in the pipe until the client has read it and closed its end.
            if matches!(read_byte(&self.pipe), Err(error)
                if error.raw_os_error() == Some(ERROR_NO_DATA))
                && start.elapsed() < TIMEOUT
            {
                return false;
            }
            self.disconnect();
            return command == Command::Quit;
        }
        false
    }

    fn disconnect(&mut self) {
        unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
        self.exchange = Exchange::Listening;
    }
}

pub fn send(command: Command) -> Result<(), String> {
    send_request(PIPE, command)
        .map_err(|error| crate::tr!(main_control_request_failed, error = error.to_string()))
}

fn send_request(name: &str, command: Command) -> io::Result<()> {
    let start = Instant::now();
    let mut pipe = loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(name)
        {
            Ok(pipe) => break pipe,
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && start.elapsed() < TIMEOUT =>
            {
                thread::sleep(Duration::from_millis(25))
            }
            Err(error) => return Err(error),
        }
    };
    let mut mode = PIPE_NOWAIT;
    if unsafe { SetNamedPipeHandleState(pipe.as_raw_handle(), &mut mode, null_mut(), null_mut()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let process = if command == Command::Quit {
        let mut id = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut id) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, id) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Some(unsafe { File::from_raw_handle(handle) })
    } else {
        None
    };
    pipe.write_all(&[command as u8])?;
    let response = loop {
        match read_byte(&pipe) {
            Ok(response) => break response,
            Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA) => {
                if start.elapsed() >= TIMEOUT {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => return Err(error),
        }
    };
    drop(pipe);
    if let Some(process) = process {
        let remaining = TIMEOUT.saturating_sub(start.elapsed()).as_millis() as u32;
        match unsafe { WaitForSingleObject(process.as_raw_handle(), remaining) } {
            0 => {}
            258 => return Err(io::ErrorKind::TimedOut.into()),
            _ => return Err(io::Error::last_os_error()),
        }
    }
    if response != 0 {
        return Err(io::Error::other(crate::tr!(main_control_cleanup_failed)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_replies_after_controller_stops_and_accepts_another_client() {
        let name = format!("{PIPE}.test.{}", std::process::id());
        let mut server = Server::bind(&name).unwrap();
        let mut controller = BridgeController::default();
        for _ in 0..2 {
            let name = name.clone();
            let client = thread::spawn(move || send_request(&name, Command::Stop));
            let start = Instant::now();
            while !client.is_finished() && start.elapsed() < Duration::from_secs(3) {
                assert!(!server.poll(&mut controller));
                thread::sleep(Duration::from_millis(5));
            }
            assert!(client.is_finished(), "no response before the test deadline");
            client.join().unwrap().unwrap();
            assert!(!server.poll(&mut controller));
        }
    }

    #[test]
    fn quit_waits_for_the_server_process_to_exit() {
        let name = format!("{PIPE}.quit-test.{}", std::process::id());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "control::tests::quit_test_server"])
            .env("OPENDS_QUIT_TEST_PIPE", &name)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let result = loop {
            match send_request(&name, Command::Quit) {
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && start.elapsed() < Duration::from_secs(3) =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                result => break result,
            }
        };
        if result.is_err() {
            let _ = child.kill();
        }
        result.unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn quit_test_server() {
        let Ok(name) = std::env::var("OPENDS_QUIT_TEST_PIPE") else {
            return;
        };
        let mut server = Server::bind(&name).unwrap();
        let mut controller = BridgeController::default();
        let start = Instant::now();
        while !server.poll(&mut controller) {
            assert!(start.elapsed() < TIMEOUT);
            thread::sleep(Duration::from_millis(5));
        }
    }
}
