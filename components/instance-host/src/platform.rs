// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{io, os::fd::AsRawFd, process::Child};

use anyhow::{ensure, Context, Result};

pub(crate) fn isolate_process_group() -> Result<()> {
    // Only the host executable opts in, before any graph or plugin is loaded.
    // SAFETY: getpid has no preconditions and cannot fail.
    let pid = unsafe { libc::getpid() };
    // SAFETY: getpgrp has no preconditions and cannot fail.
    if unsafe { libc::getpgrp() } != pid {
        ensure!(
            // SAFETY: setpgid(0, 0) only moves this process into its own new
            // group; failure is reported through errno.
            unsafe { libc::setpgid(0, 0) } == 0,
            "create instance process group: {}",
            io::Error::last_os_error()
        );
    }
    Ok(())
}

pub(crate) fn kill_owned(child: &mut Child) -> Result<()> {
    let pid = i32::try_from(child.id()).context("child PID overflow")?;
    // SAFETY: kill takes plain integers; Command::process_group(0) made this
    // exact child's PID its group ID, so only that group is signalled.
    let result = unsafe { libc::kill(-pid, libc::SIGKILL) };
    if result != 0 && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(crate) fn kill_instance() -> ! {
    // SAFETY: kill takes plain integers; the CLI checked group ownership
    // before installing this watchdog, so only this instance's group dies.
    unsafe { libc::kill(0, libc::SIGKILL) };
    std::process::exit(137);
}

pub(crate) fn nonblocking(file: &impl AsRawFd) -> Result<()> {
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is open for the borrow of `file`; F_GETFL only reads flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    ensure!(
        flags >= 0,
        "read pipe flags: {}",
        io::Error::last_os_error()
    );
    ensure!(
        // SAFETY: `fd` is open for the borrow of `file`; F_SETFL only sets
        // its status flags.
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0,
        "set pipe flags: {}",
        io::Error::last_os_error()
    );
    Ok(())
}

pub(crate) fn lock(file: &std::fs::File) -> Result<()> {
    ensure!(
        // SAFETY: the descriptor is open for the borrow of `file`; a
        // non-blocking flock only takes an advisory lock.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "state directory already has an owner: {}",
        io::Error::last_os_error()
    );
    Ok(())
}

pub(crate) fn owner_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

pub(crate) fn process_absent(pid: u32) -> Result<bool> {
    let pid = i32::try_from(pid).context("process PID overflow")?;
    ensure!(pid > 0, "invalid process identity");
    // SAFETY: signal 0 only checks that the process exists; `pid` is positive.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(true);
    }
    Err(error.into())
}
