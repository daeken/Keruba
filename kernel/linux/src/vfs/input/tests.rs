// SPDX-License-Identifier: MIT
use super::*;
use crate::ext4::{BLOCK_SIZE, tests::image};
use crate::input::Hub;

fn metadata(input_number: usize, name: &[u8]) -> Metadata {
    let mut hub = Hub::new();
    hub.open_control(1).unwrap();
    hub.ioctl(1, 0x4004_5564, 1, &mut []).unwrap(); // UI_SET_EVBIT EV_KEY
    hub.ioctl(1, 0x4004_5565, 30, &mut []).unwrap(); // UI_SET_KEYBIT KEY_A
    let mut setup = [0; 92];
    for (i, id) in [3_u16, 0x1122, 0x3344, 1].into_iter().enumerate() {
        setup[2 * i..2 * (i + 1)].copy_from_slice(&id.to_le_bytes());
    }
    setup[8..8 + name.len()].copy_from_slice(name);
    hub.ioctl(1, 0x405c_5503, 0, &mut setup).unwrap(); // UI_DEV_SETUP
    hub.ioctl(1, 0x5501, 0, &mut []).unwrap(); // UI_DEV_CREATE
    let mut meta = hub.metadata(hub.index(1).unwrap()).unwrap().clone();
    meta.input_number = input_number;
    meta
}

fn fixture(fs: &mut Vfs<'_>) -> (Node, Node) {
    let mut disk = image(256);
    fs.mount_ext4(ROOT, &mut disk, false).unwrap();
    fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
    let control = fs.register_uinput().unwrap();
    assert_eq!(fs.register_uinput(), Ok(control));
    let sys = fs.mkdir(ROOT, b"sys", 0o755, 0).unwrap();
    fs.mount_sysfs(sys, MS_NOSUID | MS_NODEV, 1).unwrap();
    (control, fs.chdir(ROOT, b"/sys").unwrap())
}

fn attr(fs: &mut Vfs<'_>, dir: Node, path: &[u8]) -> std::vec::Vec<u8> {
    let node = fs.lookup(dir, path, true).unwrap();
    let mut bytes = [0; 1024];
    let len = fs.read(node, 0, &mut bytes).unwrap();
    bytes[..len].to_vec()
}

#[test]
fn input_devices_publish_linux_paths_and_sealed_metadata() {
    let mut ram = std::vec![0; 256 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let (control, sys) = fixture(&mut fs);
    let meta = metadata(9, b"Keruba Test");
    let node = fs.publish_input(2, &meta).unwrap();
    for (node, path, number) in [
        (control, b"/dev/uinput".as_slice(), (10, 223)),
        (node, b"/dev/input/event2", (13, 66)),
    ] {
        assert_eq!(fs.lookup(ROOT, path, false), Ok(node));
        let stat = fs.stat(node).unwrap();
        assert_eq!(stat.mode, DEVICE_MODE);
        assert_eq!((stat.major, stat.minor), number);
    }
    let input = fs.chdir(sys, b"devices/virtual/input/input9").unwrap();
    let event = fs.chdir(input, b"event2").unwrap();
    for covered in [input, event] {
        assert_eq!(
            fs.mount_tmpfs(covered, b"tmpfs", 0, tmpfs::Options::default()),
            Err(EBUSY)
        );
    }
    assert_eq!(fs.chdir(sys, b"dev/char/13:66"), Ok(event));
    assert_eq!(fs.chdir(sys, b"class/input/event2"), Ok(event));
    assert_eq!(fs.chdir(sys, b"class/input/input9"), Ok(input));
    assert_eq!(fs.chdir(event, b"device"), Ok(input));
    assert_eq!(fs.chdir(event, b"subsystem"), fs.chdir(sys, b"class/input"));
    assert_eq!(fs.chdir(input, b"subsystem"), fs.chdir(sys, b"class/input"));
    assert_eq!(attr(&mut fs, event, b"dev"), b"13:66\n");
    assert_eq!(
        attr(&mut fs, event, b"uevent"),
        b"MAJOR=13\nMINOR=66\nDEVNAME=input/event2\n"
    );
    assert_eq!(attr(&mut fs, input, b"name"), b"Keruba Test\n");
    assert_eq!(attr(&mut fs, input, b"id/bustype"), b"0003\n");
    assert_eq!(attr(&mut fs, input, b"id/vendor"), b"1122\n");
    assert_eq!(attr(&mut fs, input, b"id/product"), b"3344\n");
    assert_eq!(attr(&mut fs, input, b"id/version"), b"0001\n");
    assert_eq!(attr(&mut fs, input, b"properties"), b"0\n");
    assert_eq!(attr(&mut fs, input, b"capabilities/ev"), b"3\n");
    assert_eq!(attr(&mut fs, input, b"capabilities/key"), b"40000000\n");
    assert_eq!(attr(&mut fs, input, b"capabilities/abs"), b"0\n");
    assert_eq!(
        attr(&mut fs, input, b"uevent"),
        b"PRODUCT=3/1122/3344/1\nNAME=\"Keruba Test\"\nPROP=0\nEV=3\nKEY=40000000\n"
    );
    assert_eq!(fs.mkdir(input, b"replace", 0o755, 0), Err(30));
    assert_eq!(fs.unlink(input, b"name", false), Err(30));
    let name = fs.lookup(input, b"name", false).unwrap();
    assert_eq!(fs.write(name, 0, b"x", false), Err(30));
    assert_eq!(fs.unlink(ROOT, b"/dev/input/event2", false), Err(EBUSY));
    assert_eq!(fs.link(node, ROOT, b"/dev/input/alias"), Err(EPERM));
}

#[test]
fn input_removal_preserves_open_generation_and_allows_slot_reuse() {
    let mut fs = Vfs::new_disk_heap(|| (64 << 20, 64 << 20));
    let (_, sys) = fixture(&mut fs);
    let old_meta = metadata(20, b"old");
    let keep_meta = metadata(21, b"keep");
    let new_meta = metadata(22, b"new");
    let old = fs.publish_input(0, &old_meta).unwrap();
    let keep = fs.publish_input(1, &keep_meta).unwrap();
    assert_eq!(fs.publish_input(0, &new_meta), Err(EEXIST));
    assert_eq!(fs.publish_input(2, &old_meta), Err(EEXIST));
    assert_eq!(fs.publish_input(usize::MAX, &new_meta), Err(EINVAL));

    fs.retain(old).unwrap();
    let old_name = fs.lookup(sys, b"class/input/input20/name", true).unwrap();
    fs.retain(old_name).unwrap();
    fs.unpublish_input(0, &old_meta, old).unwrap();
    for path in [
        b"devices/virtual/input/input20".as_slice(),
        b"class/input/input20",
        b"class/input/event0",
        b"dev/char/13:64",
    ] {
        assert_eq!(fs.lookup(sys, path, false), Err(ENOENT));
    }
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", false), Err(ENOENT));
    assert_eq!(fs.stat(old).unwrap().nlink, 0);
    assert_eq!(fs.stat(old_name).unwrap().nlink, 0);
    assert_eq!(attr(&mut fs, sys, b"class/input/event1/dev"), b"13:65\n");
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event1", false), Ok(keep));
    let new = fs.publish_input(0, &new_meta).unwrap();
    assert_ne!(new, old);
    assert_eq!(fs.unpublish_input(0, &old_meta, old), Err(ENOENT));
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", false), Ok(new));
    fs.release(old).unwrap();
    fs.release(old_name).unwrap();
    assert_eq!(fs.stat(old), Err(ENOENT));
    assert_eq!(fs.stat(old_name), Err(ENOENT));
    fs.unpublish_input(0, &new_meta, new).unwrap();
    fs.unpublish_input(1, &keep_meta, keep).unwrap();
}

#[test]
fn input_metadata_collision_rolls_back_only_the_new_entries() {
    let mut ram = std::vec![0; 256 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let (_, sys) = fixture(&mut fs);
    let dirs = fs.input_sysfs_dirs().unwrap().unwrap();
    let mut stand_in = SysfsEntries {
        root: Some(sys),
        ..Default::default()
    };
    let existing = fs
        .add_input_sysfs(
            &mut stand_in,
            dirs.char_devices,
            b"13:64",
            Stat {
                mode: S_IFREG | 0o444,
                ..Stat::default()
            },
            b"reserved\n",
        )
        .unwrap();
    let meta = metadata(9, b"partial");
    assert_eq!(fs.publish_input(0, &meta), Err(EEXIST));
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", false), Err(ENOENT));
    for path in [
        b"devices/virtual/input/input9".as_slice(),
        b"class/input/input9",
        b"class/input/event0",
    ] {
        assert_eq!(fs.lookup(sys, path, false), Err(ENOENT));
    }
    assert_eq!(fs.lookup(sys, b"dev/char/13:64", false), Ok(existing));
    assert_eq!(fs.unlink(dirs.char_devices, b"13:64", false), Err(30));
    fs.remove_input_sysfs(stand_in);
    assert!(fs.publish_input(0, &meta).is_ok());
}

#[test]
fn replacing_sysfs_does_not_reuse_a_dead_mount_generation() {
    let mut ram = std::vec![0; 256 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let (_, sys) = fixture(&mut fs);
    let meta = metadata(4, b"present");
    let event = fs.publish_input(0, &meta).unwrap();
    fs.umount_tmpfs(sys).unwrap();
    let covered = fs.chdir(ROOT, b"/sys").unwrap();
    fs.mount_sysfs(covered, 0, 1).unwrap();
    let sys_new = fs.chdir(ROOT, b"/sys").unwrap();
    assert_ne!(sys_new, sys);
    fs.unpublish_input(0, &meta, event).unwrap();
    let new = fs.publish_input(0, &meta).unwrap();
    assert_eq!(
        attr(&mut fs, sys_new, b"class/input/event0/dev"),
        b"13:64\n"
    );
    fs.unpublish_input(0, &meta, new).unwrap();
}

#[test]
fn input_endpoints_stay_volatile_on_readonly_ext4() {
    let mut disk = image(256);
    let mut staging = std::vec![[0; BLOCK_SIZE]; 32];
    let mut ram = std::vec![0; 256 * 1024];
    {
        let mut fs = Vfs::new(&mut ram);
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
        fs.mkdir(ROOT, b"dev/input", 0o755, 0).unwrap();
        fs.finish_ext4(&mut disk, &mut staging).unwrap();
    }
    for readonly in [false, true] {
        let mut fs = Vfs::new(&mut ram);
        fs.mount_ext4(ROOT, &mut disk, readonly).unwrap();
        let dev = fs.chdir(ROOT, b"dev").unwrap();
        let dir = fs.chdir(dev, b"input").unwrap();
        let before = [fs.stat(dev).unwrap(), fs.stat(dir).unwrap()];
        fs.set_now(Timespec {
            sec: 1_700_000_100,
            nsec: 0,
        });
        let control = fs.register_uinput().unwrap();
        let meta = metadata(1, b"no sysfs");
        let event = fs.publish_input(0, &meta).unwrap();
        assert!(!fs.on_ext4(control) && !fs.on_ext4(event));
        assert_eq!(fs.lookup(dir, b"event0", false), Ok(event));
        assert_eq!(before, [fs.stat(dev).unwrap(), fs.stat(dir).unwrap()]);
        fs.unpublish_input(0, &meta, event).unwrap();
        assert_eq!(before, [fs.stat(dev).unwrap(), fs.stat(dir).unwrap()]);
        assert_eq!(fs.lookup(dir, b"event0", false), Err(ENOENT));
        fs.finish_ext4(&mut disk, &mut staging).unwrap();
    }
    let mut fs = Vfs::new(&mut ram);
    fs.mount_ext4(ROOT, &mut disk, true).unwrap();
    assert_eq!(fs.lookup(ROOT, b"/dev/uinput", false), Err(ENOENT));
    assert_eq!(fs.lookup(ROOT, b"/dev/input/event0", false), Err(ENOENT));
}
