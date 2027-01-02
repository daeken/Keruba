# Weston multitasking on Xavier

Boot 148 on physical Jetson AGX Xavier used Keruba `ec20b2fd` and the
pthread fixture at `dde69509`. Each of two rounds went from 5 to 64 guest
tasks and back to 5. The fixture parked 59 workers, verified their procfs
thread IDs, observed `EAGAIN` on the next creation and joined all 59.

In one Weston session with Mesa's default glthread setting, two
`weston-simple-egl` clients and CUDA Tide completed with the terminal and
virtual input fixture still running. The terminal received all 18 key
events for the fixture's fixed `uname -a` and Return sequence. One task
sample while the graphics clients were running counted 38 tasks, above
the former 32-task limit. That sample does not measure peak usage.

Two further launches ran glmark2's OpenGL jellyfish through Zink and NVK,
the Vulkan cube through NVK, and CUDA Tide. All three applications
completed in both launches. The first launch's HDMI capture did not
clearly show the cube. The second launch rendered 172 cube frames. Across
all three launches, Tide completed 240 Wayland commits, 240 callbacks and
240 buffer releases per run, compared the 120 repeated phases byte for
byte and reported the same stream hash with guards and alpha intact.

![Vulkan, OpenGL ES and CUDA on the same desktop](keruba-gpu-trio.png)

The still is the second HDMI sample scaled to 1280×720.

[Watch the second trio on HDMI](keruba-gpu-trio.mp4) or [watch the two EGL
clients with Tide](keruba-multitasking.mp4). The trio capture has 57
distinct samples of 64 at nominal 8 Hz. Disjoint luma patches in the
jellyfish, cube, Tide and wallpaper have respectively 57, 35, 35 and 1
distinct values. All three application patches change together in 34 of
63 adjacent sample pairs, while the wallpaper patch stays fixed. The
applications' streams overlapped on the desktop. Keruba dispatched one
GPU batch at a time.

The [selected receipt](board-148.txt) can be checked with
`python3 check.py`. Add `--media` to verify the two videos and the still,
`--git REPO` to check the source revisions, or `--raw CAPTURE` to replay
against the original evidence directory or sealed ZIP.
