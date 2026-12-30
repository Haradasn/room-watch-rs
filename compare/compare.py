"""Compare roomwatch with room-watch's scripts/watch.py on the same MJPEG video.

Needs opencv-python and the release build (cargo build --release --examples).
Usage: python compare.py path/to/watch.py video.mjpeg
"""

import importlib.util
import os
import subprocess
import sys
import time

WATCH, VIDEO = sys.argv[1], sys.argv[-1]
HERE = os.path.dirname(os.path.abspath(__file__))
RUST = os.path.join(HERE, "../target/release/examples/every_frame")


def python_side():
    import cv2

    spec = importlib.util.spec_from_file_location("watch", WATCH)
    w = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(w)
    cap, prev, streak, i = cv2.VideoCapture(VIDEO), None, 0, 0
    while (frame := w.read(cv2, cap, 0)) is not None:
        gray = w.to_gray(cv2, frame)
        if prev is not None:
            ratio, center = w.motion(cv2, prev, gray, 25)
            streak = streak + 1 if ratio >= 0.005 else 0
            if streak >= 2:
                print(i, f"{ratio:.4f}", w.where(*center))
        prev, i = gray, i + 1


def measure(cmd):
    start = time.time()
    with open(VIDEO, "rb") as video:
        p = subprocess.Popen(cmd, stdin=video, stdout=subprocess.PIPE, text=True)
        lines = p.stdout.read().splitlines()
        _, status, use = os.wait4(p.pid, 0)
    assert status == 0, cmd
    unit = 1 << 20 if sys.platform == "darwin" else 1 << 10  # ru_maxrss is bytes on macOS
    print(f"  {time.time() - start:.2f} s, CPU {use.ru_utime + use.ru_stime:.2f} s, "
          f"memory {use.ru_maxrss // unit} MB")
    return {int(a): (float(b), c) for a, b, c in map(str.split, lines)}


if "--python-side" in sys.argv:
    python_side()
else:
    print("Python + OpenCV")
    old = measure([sys.executable, __file__, WATCH, "--python-side", VIDEO])
    print("Rust")
    new = measure([RUST])
    both = old.keys() & new.keys()
    print(f"frames with motion: {len(old)} / {len(new)}, in only one of them: {len(old.keys() ^ new.keys())}")
    print(f"different place: {sum(old[i][1] != new[i][1] for i in both)}, "
          f"largest difference in ratio: {max((abs(old[i][0] - new[i][0]) for i in both), default=0):.4f}")
