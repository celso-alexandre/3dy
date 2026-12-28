"""Opens the real window with a cube, slices it with the official program, saves it and keeps pictures."""
import base64, io, os, queue, subprocess, sys, threading, time

program, cube, folder = (os.path.abspath(path) for path in sys.argv[1:4])
os.makedirs(folder, exist_ok=True)
environment = dict(os.environ, THREEDY_WITHOUT_PROTECTION="for tests only", THREEDY_LANGUAGE="en", THREEDY_SMALL_COMPUTER="1", RUST_BACKTRACE="1")
errors = open(os.path.join(folder, "errors.txt"), "w")
start = os.environ.get("LOCKED", "").split("|") if os.environ.get("LOCKED") else []
app = subprocess.Popen([*start, program, "--commands", cube], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors, env=environment)
lines = queue.Queue()
threading.Thread(target=lambda: [lines.put(line.decode("utf-8", "replace").rstrip()) for line in app.stdout], daemon=True).start()


def say(line):
    app.stdin.write((line + "\n").encode())
    app.stdin.flush()


def answer(start, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        try:
            line = lines.get(timeout=0.5)
        except queue.Empty:
            if app.poll() is not None:
                raise SystemExit(f"the app ended with {app.returncode}")
            continue
        if line.startswith(start):
            return line
    raise SystemExit(f"no answer to {start}")


def until(what, is_true, seconds):
    end = time.time() + seconds
    state = ""
    while time.time() < end:
        say("state")
        state = answer("state")
        if is_true(state):
            print("ok  ", what, flush=True)
            return state
        time.sleep(0.4)
    print("LAST STATE", state[:1800])
    raise SystemExit(f"did not happen: {what}")


def shot(name):
    path = os.path.join(folder, name + ".ppm")
    for _ in range(6):
        time.sleep(1)
        say("shot " + path)
        end = time.time() + 8
        while time.time() < end and not os.path.exists(path):
            time.sleep(0.3)
        if os.path.exists(path):
            break
    else:
        print("NO PICTURE", name, flush=True)
        return
    time.sleep(1)
    from PIL import Image
    picture = Image.open(path).convert("RGB")
    picture.thumbnail((900, 900))
    small = io.BytesIO()
    picture.save(small, "JPEG", quality=60)
    print("PICTURE", os.path.basename(folder), name, base64.b64encode(small.getvalue()).decode(), flush=True)


try:
    until("the cube is open", lambda state: "tabs=1 " in state and "opening=0" in state and "items=1" in state, 90)
    shot("1-open")
    if start:
        say("quit")
        app.wait(20)
        raise SystemExit(0)
    say("slice")
    state = until("the plate is sliced", lambda state: " sliced=" in state and " sliced=0 " not in state, 150)
    print("     ", state[state.index(" slicing="):][:120])
    shot("2-sliced")
    saved = os.path.join(folder, "saved.3mf")
    say("save-as " + saved)
    until("the file is saved", lambda _: os.path.exists(saved) and os.path.getsize(saved) > 10000, 30)
    say("quit")
    app.wait(20)
finally:
    app.kill()
    errors.close()
    print("--- errors of the app\n" + open(os.path.join(folder, "errors.txt"), errors="replace").read()[-3500:])
