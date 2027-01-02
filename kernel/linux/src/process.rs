//! Fork creates a private root. CLONE_VM gives a separate process a
//! continuation on the same root. CLONE_FILES independently shares
//! the caller's descriptor table. Only vfork suspends the parent until
//! exec or exit. PIDs increase monotonically across slot reuse.

use crate::{Kernel, RESUME, RETRY, State, Task, exec, memory};
use keruba_linux::{
    fd::{FD_CLOEXEC, Target},
    signal::{SA_NOCLDWAIT, SIG_IGN, SignalInfo},
    vfs,
    vfs::Result,
};

mod clone;
mod group;
mod members;
pub(crate) use members::Members;
mod threads;
pub(crate) use group::{GroupId, Process, Processes};
mod wait;

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests;

const SIGCHLD: u8 = 17;
const VM: usize = 0x100;
pub(crate) const CLONE_FILES: usize = 0x400;
const PIDFD: usize = 0x1000;
const VFORK: usize = 0x4000;
const SETTLS: usize = 0x80000;
const PARENT_SETTID: usize = 0x100000;
const CHILD_CLEARTID: usize = 0x200000;
const CHILD_SETTID: usize = 0x1000000;
const CLEAR_SIGHAND: usize = 1 << 32;

impl Kernel<'_> {
    // The high two bits of a robust mutex word are flags. Never issue an
    // owner ID that could overlap them or alias an earlier lifetime.
    fn reserve_tid(&self) -> Result<(i32, i32)> {
        crate::futex::reserve_tid(self.next_pid)
    }

    fn clone_waitable(&mut self, request: clone::Waitable) -> Result<usize> {
        let clone::Waitable {
            flags,
            sp,
            ptid,
            pidfd,
            tls,
            ctid,
        } = request;
        // VM ownership is independent of both parent suspension and PID.
        let share_vm = flags & VM != 0;
        let vfork = flags & VFORK != 0;
        if vfork && !share_vm {
            return Err(22);
        }
        #[cfg(keruba_x86)]
        if flags & SETTLS != 0 {
            crate::x86_abi::validate_tls_base(tls)?;
        }
        if flags & PIDFD != 0 {
            self.check_write(pidfd, 4)?;
        }
        if flags & PARENT_SETTID != 0 {
            self.check_write(ptid, 4)?;
        }
        if flags & CHILD_SETTID != 0 {
            self.check_write(ctid, 4)?
        }
        let i = self
            .tasks
            .iter()
            .position(|t| t.state == State::Free)
            .ok_or(11)?;
        let new_table = if flags & CLONE_FILES == 0 {
            Some(self.tables.vacant()?)
        } else {
            None
        };
        let (pid, next) = self.reserve_tid()?;
        let p = self.current;
        let parent = &mut self.tasks[p];
        let (new_mm, shared_context) = if share_vm {
            (
                None,
                Some(
                    self.memory
                        .thread(self.spaces[parent.mm].space(), parent.ctx().regs)?,
                ),
            )
        } else {
            (Some(self.spaces.vacant()?), None)
        };
        let process = &self.processes[parent.group];
        let cwd = process.cwd;
        self.fs.retain(cwd)?;
        // Only private copies take extra open-file references. Take them
        // before installing a pidfd. A shared table sees the new handle
        // immediately, while a fork copy must not inherit it.
        let mut copy = None;
        let mut duplicate = None;
        let prepared = (|| {
            if let Some(key) = new_table {
                copy = Some((key, self.files.prepare_fork(&self.tables[parent.fd_table])?));
            }
            if !share_vm {
                duplicate = Some(self.memory.duplicate(self.spaces[parent.mm].space())?);
            }
            if flags & PIDFD != 0 {
                self.files
                    .pidfd_open(&mut self.tables[parent.fd_table], process.nofile, pid, 0)
                    .map(Some)
            } else {
                Ok(None)
            }
        })();
        let handle = match prepared {
            Ok(output) => output,
            Err(error) => {
                if let Some(space) = duplicate {
                    self.memory.destroy(space);
                }
                if let Some((_, pending)) = copy {
                    // The original table is still in place. Give back the
                    // exact increments without running final-close hooks.
                    self.files.cancel_fork(pending);
                }
                self.fs.release(cwd).unwrap();
                return Err(error);
            }
        };
        // No operation below this point can fail. In particular, a failed
        // pidfd allocation never leaves a vfork parent parked.
        let (mm, mut ctx) = if let Some(space) = duplicate {
            let (ctx, space) = self.memory.bind(space, parent.ctx().regs).split();
            let vm = self.spaces[parent.mm].fork(space);
            (self.spaces.put(new_mm.unwrap(), vm), ctx)
        } else {
            if vfork {
                parent.state = State::Vfork;
            }
            (self.spaces.share(parent.mm), shared_context.unwrap())
        };
        self.fs
            .retain_executable(process.exe.as_ref().expect("live executable"))
            .unwrap();
        self.next_pid = next;
        ctx.regs.x[0] = 0;
        if sp != 0 {
            ctx.regs.sp = sp
        }
        if flags & SETTLS != 0 {
            ctx.regs.tls = tls
        }
        // Both output words belong to the original process. A private
        // fork snapshot predates both writes. Only clone3 can request
        // both outputs because legacy clone supplies just one pointer.
        let parent_space = self.spaces[parent.mm].space();
        if let Some(fd) = handle {
            self.memory
                .write(parent_space, pidfd, &fd.to_le_bytes())
                .unwrap();
        }
        if flags & PARENT_SETTID != 0 {
            self.memory
                .write(parent_space, ptid, &pid.to_le_bytes())
                .unwrap();
        }
        if flags & CHILD_SETTID != 0 {
            let space = self.spaces[mm].space();
            if !share_vm {
                self.memory.activate(space);
            }
            self.memory.write(space, ctid, &pid.to_le_bytes()).unwrap();
            if !share_vm {
                // Resume the caller's address space before any further
                // copies on its behalf, even without a scheduler pass.
                self.memory.activate(parent_space);
            }
        }
        let mut dispositions = process.dispositions.fork();
        if flags & CLEAR_SIGHAND != 0 {
            dispositions.exec();
        }
        let child = Process {
            parent_tid: parent.tid,
            pgid: process.pgid,
            sid: process.sid,
            has_ctty: process.has_ctty,
            cwd,
            #[cfg(feature = "large-root")]
            cgroup: process.cgroup,
            exe: process.exe,
            oom_score_adj: process.oom_score_adj,
            umask: process.umask,
            stack_limit: process.stack_limit,
            nofile: process.nofile,
            dispositions,
            ..Process::new(pid, process.pid)
        };
        self.tasks[i] = Task {
            state: State::Live,
            tid: pid,
            group: self.processes.insert(i, child),
            context: Some(ctx),
            mm,
            affinity: parent.affinity,
            priority: parent.priority.inherited(),
            last_cpu: parent.last_cpu,
            fd_table: match copy {
                Some((key, pending)) => self.tables.put_files(key, pending.into_table()),
                None => self.tables.share(parent.fd_table),
            },
            command: parent.command,
            usage: crate::procfs::Usage::new(),
            groups: parent.groups,
            caps: parent.caps,
            signals: if share_vm && !vfork {
                parent.signals.shared_vm_child()
            } else {
                parent.signals.fork()
            },
            clear_tid: if flags & CHILD_CLEARTID != 0 { ctid } else { 0 },
            vfork_parent: vfork.then_some((p, parent.tid)),
            ..Task::empty()
        };
        self.fs.publish_task(i, pid);
        Ok(pid as usize)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn legacy_fork(&mut self, vfork: bool) -> Result<usize> {
        self.clone_process([
            SIGCHLD as usize | if vfork { VM | VFORK } else { 0 },
            0,
            0,
            0,
            0,
            0,
        ])
    }

    fn release_vfork(&mut self, i: usize) {
        let mm = self.tasks[i].mm;
        if let Some((slot, pid)) = self.tasks[i].vfork_parent.take() {
            let parent = &self.tasks[slot];
            if parent.state == State::Vfork && parent.tid == pid && parent.mm == mm {
                // vfork and job control are independent. A stopped sibling
                // cannot run or leave the group until it is resumed or killed.
                let stopped = self
                    .tasks
                    .iter()
                    .any(|t| t.group == parent.group && t.state == State::Stopped);
                self.tasks[slot].state = if stopped { State::Stopped } else { State::Live };
            }
        }
    }
    fn execve(
        &mut self,
        dirfd: i32,
        name: usize,
        argv: usize,
        env: usize,
        flags: u32,
    ) -> Result<usize> {
        const AT_FDCWD: i32 = -100;
        const NOFOLLOW: u32 = 0x100;
        const EMPTY_PATH: u32 = 0x1000;
        if flags & !(NOFOLLOW | EMPTY_PATH) != 0 {
            return Err(22);
        }
        let mut path = [0u8; 4096];
        let mut len = self.cstr(name, &mut path)?;
        let cwd = self.process().cwd;
        let empty_path = len == 0;
        let (file, entry) = if empty_path {
            if flags & EMPTY_PATH == 0 {
                return Err(2);
            }
            if dirfd == AT_FDCWD {
                return Err(13);
            }
            let Target::File(node) = self.fd_target(dirfd)? else {
                return Err(13);
            };
            (node, self.files.opened_link(self.fds(), dirfd)?)
        } else {
            let path = &path[..len];
            let base = self.at(dirfd, path)?;
            if let Some(link) = self.proc_link(base, path)? {
                if flags & NOFOLLOW != 0 {
                    return Err(40);
                }
                let entry = link.entry.ok_or(13)?;
                (entry.node(), Some(entry))
            } else {
                self.fs.lookup_named(base, path, flags & NOFOLLOW == 0)?
            }
        };
        if self.fs.stat(file)?.mode & vfs::S_IFMT == vfs::S_IFLNK {
            return Err(40);
        }
        #[cfg(feature = "disk")]
        self.disk.cache(&mut self.fs, file)?;
        #[cfg(keruba_file_alias)]
        self.memory.flush_shared(&mut self.fs, file, 0..usize::MAX);
        if dirfd != AT_FDCWD && !path[..len].starts_with(b"/") {
            // Linux exposes a dirfd-relative executable as /dev/fd/N[/name].
            // A script interpreter cannot re-open an already closed dirfd.
            let mut prefix = [0; 2];
            if self.files.getfd(self.fds(), dirfd)? & FD_CLOEXEC != 0
                && self.fs.read_at(file, 0, &mut prefix) == Ok(2)
                && prefix == *b"#!"
            {
                return Err(2);
            }
            let mut digits = [0; 10];
            let mut offset = digits.len();
            let mut number = dirfd as u32;
            loop {
                offset -= 1;
                digits[offset] = b'0' + (number % 10) as u8;
                number /= 10;
                if number == 0 {
                    break;
                }
            }
            let prefix = b"/dev/fd/";
            let end = prefix.len() + digits.len() - offset;
            let start = end + usize::from(len != 0);
            if start + len >= path.len() {
                return Err(36);
            }
            path.copy_within(..len, start);
            path[..prefix.len()].copy_from_slice(prefix);
            path[prefix.len()..end].copy_from_slice(&digits[offset..]);
            if len != 0 {
                path[end] = b'/'
            }
            len += start;
        }
        let args = exec::Arguments::from_user(&self.memory, self.space(), argv, env)?;
        let mm = self.task().mm;
        let new_mm = if self.spaces.users(&self.tasks, self.current) > 1 {
            Some(self.spaces.vacant()?)
        } else {
            None
        };
        let stack_limit = self.process().stack_limit;
        let image = exec::load_node(
            &mut self.memory,
            &mut self.fs,
            #[cfg(feature = "disk")]
            &mut self.disk,
            exec::Program {
                file: entry.ok_or(13)?,
                path: &path[..len],
                empty_path,
                stack_limit,
            },
            cwd,
            &args,
            self.net.seed()?,
        )?;
        // Siblings retire at exec. Only a different process can keep
        // using this table after the new image starts. Split it before
        // committing exec or closing CLOEXEC descriptors. An admission
        // failure leaves the original process and all owners untouched.
        let caller = self.task();
        if self.tasks.iter().any(|task| {
            task.active() && task.group != caller.group && task.fd_table == caller.fd_table
        }) && let Err(error) = self.unshare_files()
        {
            self.memory.destroy(image.space);
            return Err(error);
        }
        self.fs
            .retain_executable(&image.file)
            .expect("loaded executable");
        let old = self
            .process_mut()
            .exe
            .replace(image.file)
            .expect("live executable");
        self.fs.release_executable(&old).unwrap();
        self.become_leader();
        self.task_mut().command = image.command;
        assert!(self.task().mm == mm);
        if self.spaces.users(&self.tasks, self.current) > 1 {
            let key = new_mm.expect("preflighted shared exec");
            let (context, space) = self.memory.bind(image.space, image.regs).split();
            let mut prepared = Some((crate::vm::Vm::new(space, image.brk), context));
            assert!(crate::resources::commit_shared_exec(
                &mut self.spaces,
                &mut self.tasks,
                self.current,
                key,
                &mut prepared,
            ));
        } else {
            let task = &mut self.tasks[self.current];
            let old_root = self.spaces[mm].space.take().unwrap();
            let mut context = task.context.take().unwrap().pair(old_root);
            self.memory.replace(&mut context, image.space, image.regs);
            let (context, space) = context.split();
            self.spaces[mm] = crate::vm::Vm::new(space, image.brk);
            task.context = Some(context);
        }
        let task = &mut self.tasks[self.current];
        task.signals.exec();
        self.processes[task.group].dispositions.exec();
        self.processes[task.group].execed = true;
        task.caps.exec();
        self.files
            .close_exec(&mut self.tables[task.fd_table], &mut self.fs, |id| {
                self.net.close(id)
            })
            .unwrap();
        Err(RESUME)
    }
    fn release_task(&mut self, i: usize) {
        self.spaces.users(&self.tasks, i);
        self.tables.users(&self.tasks, i);
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::canceled(i);
        let task = &mut self.tasks[i];
        let process = &mut self.processes[task.group];
        // A sibling can be resident while a worker holds the group's root.
        // Every local release requires the root back, even before its last use.
        let root = self.spaces[task.mm]
            .space
            .as_ref()
            .expect("retiring remote root");
        self.memory.check_release(task.ctx(), root);
        let detached = crate::resources::detach(
            i,
            &mut process.members,
            &mut task.context,
            &mut task.mm,
            &mut task.fd_table,
            &mut self.spaces,
            &mut self.tables,
        )
        .expect("retiring an unowned thread");
        task.pending = crate::blocking::Pending::EMPTY;
        process.departed.add(task.usage);

        if let Some(mut fds) = detached.files {
            self.files
                .close_all(&mut fds, &mut self.fs, |id| self.net.close(id))
                .unwrap();
        }
        if detached.last_thread {
            self.fs.release(process.cwd).unwrap();
            self.fs
                .release_executable(&process.exe.take().expect("live executable"))
                .unwrap();
        }
        if let Some(vm) = detached.vm {
            self.memory
                .destroy(vm.space.expect("checked resident root"))
        }
        #[cfg(keruba_file_alias)]
        let _ = self.memory.reap_shared(&mut self.fs, &mut self.disk);
        #[cfg(keruba_network)]
        self.reap_unix_rights();
    }
    pub(crate) fn assert_task_ownership(&self) {
        self.spaces.assert_owners(&self.tasks);
        self.tables.assert_owners(&self.tasks);
        self.processes.assert_owners(&self.tasks);
        for task in self.tasks.iter().filter(|t| t.active()) {
            assert!(self.tables[task.fd_table].record_owner_is(task.fd_table.identity()));
        }
    }

    /// Called only after every worker has returned its root. No thread will
    /// run again, so no user writes, futex wakes or child notifications are
    /// needed. Keep proc names available until all descriptions have closed.
    pub(crate) fn drain_tasks(&mut self) {
        assert!(
            (1..memory::MAX_CPUS).all(|cpu| !self.memory.busy(cpu)),
            "outstanding worker"
        );
        self.assert_task_ownership();
        for i in 0..self.tasks.len() {
            if self.tasks[i].active() {
                self.release_task(i);
            }
            let task = &self.tasks[i];
            assert!(task.context.is_none());
            assert!(task.mm == crate::resources::Key::NONE);
            assert!(task.fd_table == crate::resources::Key::NONE);
            let wait = &task.pending;
            assert!(
                wait.is_none()
                    && wait.deadline.is_none()
                    && wait.saved_mask.is_none()
                    && wait.futex.is_none()
            );
        }
        self.spaces.assert_drained();
        self.tables.assert_drained();
        self.files.assert_drained();

        // Workers live below their leader's task directory. Include departed
        // leaders and unreaped zombies, which still reserve a PID and proc names.
        for leader in [false, true] {
            for (i, task) in self.tasks.iter_mut().enumerate() {
                if task.state == State::Free || task.leader() != leader {
                    continue;
                }
                self.fs.unpublish_task(i);
                if leader {
                    self.processes.remove(task.group);
                }
                *task = Task::empty();
            }
        }
        assert!(self.processes.iter_mut().next().is_none());
    }

    pub(crate) fn shutdown(&mut self) -> ! {
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::stopping();
        self.flush_serial();
        self.drain_workers();
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::before_drain(self);
        self.drain_tasks();
        #[cfg(keruba_file_alias)]
        if let Err(e) = self.memory.reap_shared(&mut self.fs, &mut self.disk) {
            // No further guest can run. Leave the volume unclean and
            // report the failure instead of publishing a clean shutdown.
            #[cfg(feature = "diagnostics")]
            crate::diagnostics::shutdown(false);
            let _ = self.disk.stop(&self.uart);
            #[cfg(keruba_network)]
            self.net.stop();
            self.uart.write_args(format_args!(
                "Keruba disk shutdown errno {e}, shared writeback failed, offline check required\n"
            ));
            memory::poweroff()
        }
        #[cfg(keruba_xavier_raw)]
        if let Err(e) = self.blocks.stop() {
            self.uart
                .write_args(format_args!("Keruba controller shutdown errno {e}\n"));
            memory::poweroff()
        }
        self.fs.assert_drained();
        #[cfg(feature = "disk")]
        let disk_status = self.disk.shutdown(&mut self.fs, &self.uart);
        self.memory.assert_drained();
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::drained();
        if self.audit {
            let (retired, frame, old, fresh) = self.memory.check_reuse();
            self.uart.write_args(format_args!(
                "Keruba MMU drained={retired} frame={frame} old={old} new={fresh} zero=4096\n"
            ));
        }
        #[cfg(keruba_network)]
        self.net.stop();
        // Finish the memory audit and stop the devices even on I/O error.
        // Only a clean volume may publish the normal terminal marker.
        #[cfg(feature = "disk")]
        if let Err(e) = disk_status {
            #[cfg(feature = "diagnostics")]
            crate::diagnostics::shutdown(false);
            self.uart.write_args(format_args!(
                "Keruba disk shutdown errno {e}, offline check required\n"
            ));
            memory::poweroff()
        }
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::shutdown(true);
        #[cfg(all(keruba_xavier, not(test)))]
        if self.cpus == 1 {
            self.uart.write_args(format_args!(
                "Keruba timer preemptions={}\n",
                self.tick.preemptions()
            ));
        }
        self.uart.write_line("Keruba power down");
        memory::poweroff()
    }
    pub(crate) fn exit_current(&mut self, status: u32) {
        let group = self.task().group;
        let pid = group.pid;
        let ppid = self.process().ppid;
        if pid == 1 {
            self.flush_serial();
            self.uart
                .write_args(format_args!("Keruba init wait status {status}\n"));
            self.shutdown();
        }
        self.reparent_children(threads::ParentChange::GroupExit);
        self.retire_siblings();
        self.retire_thread(self.current);
        if self.current != group.slot {
            self.tasks[self.current] = Task::empty();
            self.current = group.slot;
        }
        self.tasks[group.slot].state = State::Zombie(status);
        if self.process().sid == pid {
            self.processes.set_session_tty(pid, false);
        }
        if self.tty.session == pid {
            self.tty.session = 0;
            self.tty.fg = 0
        }
        if let Some(id) = self.files.ptys.controlling(pid) {
            let tty = self.files.ptys.tty_mut(id).expect("session");
            tty.session = 0;
            tty.fg = 0;
        }
        let reap = self
            .find_pid(ppid)
            .is_some_and(|i| self.notify_child_exit(self.tasks[i].group, pid, status));
        #[cfg(feature = "large-root")]
        self.cgroup_task_exited(self.current);
        if reap {
            self.reap_zombie(self.current);
        }
    }
    fn notify_child_exit(&mut self, parent: GroupId, pid: i32, status: u32) -> bool {
        let disposition = self.processes[parent].dispositions.action(SIGCHLD).unwrap();
        if disposition.handler == SIG_IGN {
            return true;
        }
        let _ = self.queue_group(parent, wait::exit_info(pid, status));
        disposition.flags & SA_NOCLDWAIT != 0
    }
    fn reap_zombie(&mut self, i: usize) {
        assert!(matches!(self.tasks[i].state, State::Zombie(_)));
        self.fs.unpublish_task(i);
        self.processes.remove(self.tasks[i].group);
        self.tasks[i] = Task::empty();
    }
    fn setpgid(&mut self, pid: i32, group: i32) -> Result<usize> {
        if group < 0 {
            return Err(22);
        }
        let (me, sid) = (self.process().pid, self.process().sid);
        let pid = if pid == 0 { me } else { pid };
        let group = if group == 0 { pid } else { group };
        let i = self.find_pid(pid).ok_or(3)?;
        let t = &self.processes[self.tasks[i].group];
        if pid != me && t.ppid != me {
            return Err(3);
        }
        if pid != me && t.execed {
            return Err(13);
        }
        if t.sid != sid || pid == sid {
            return Err(1);
        }
        if group != pid
            && !self.tasks.iter().any(|t| {
                t.state != State::Free
                    && self.processes[t.group].sid == sid
                    && self.processes[t.group].pgid == group
            })
        {
            return Err(1);
        }
        self.processes[self.tasks[i].group].pgid = group;
        Ok(0)
    }
    pub(crate) fn find_tid(&self, tid: i32) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.tid == tid && t.state != State::Free)
    }
    fn find_pid(&self, pid: i32) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.leader() && t.tid == pid && t.state != State::Free)
    }
    pub(crate) fn process_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        match num {
            93 | 94 => {
                let status = ((a[0] as u32) & 255) << 8;
                if num == 93 {
                    self.exit_thread(status);
                } else {
                    self.exit_current(status);
                }
                Err(RESUME)
            }
            96 => {
                self.task_mut().clear_tid = a[0];
                Ok(self.task().tid as usize)
            }
            154 => self.setpgid(a[0] as i32, a[1] as i32),
            155 | 156 => {
                let i = if a[0] == 0 {
                    self.current
                } else {
                    self.find_tid(a[0] as i32).ok_or(3)?
                };
                Ok(if num == 155 {
                    self.processes[self.tasks[i].group].pgid
                } else {
                    self.processes[self.tasks[i].group].sid
                } as usize)
            }
            157 => {
                let pid = self.process().pid;
                if self
                    .tasks
                    .iter()
                    .any(|t| t.state != State::Free && self.processes[t.group].pgid == pid)
                {
                    return Err(1);
                }
                self.process_mut().pgid = pid;
                self.process_mut().sid = pid;
                self.process_mut().has_ctty = false;
                Ok(pid as usize)
            }
            165 => self.getrusage(a[0] as i32, a[1]),
            172 => Ok(self.process().pid as usize),
            178 => Ok(self.task().tid as usize),
            173 => Ok(self.process().ppid as usize),
            220 => self.clone_process(a),
            435 => self.clone3(a[0], a[1]),
            221 => self.execve(-100, a[0], a[1], a[2], 0),
            281 => self.execve(a[0] as i32, a[1], a[2], a[3], a[4] as u32),
            95 | 260 => self.wait(num == 95, a),
            _ => Err(38),
        }
    }
}
