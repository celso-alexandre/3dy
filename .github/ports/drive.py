"""Opens the real window with a cube, slices it with the official program, saves it and keeps pictures."""
import os, queue, subprocess, sys, threading, time

program, cube, folder = (os.path.abspath(path) for path in sys.argv[1:4])
os.makedirs(folder, exist_ok=True)
environment = dict(os.environ, THREEDY_WITHOUT_PROTECTION="for tests only", THREEDY_LANGUAGE="en", RUST_BACKTRACE="1")
errors = open(os.path.join(folder, "errors.txt"), "w")
app = subprocess.Popen([program, "--commands", cube], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors, env=environment, text=True, encoding="utf-8", bufsize=1)
lines = queue.Queue()
threading.Thread(target=lambda: [lines.put(line.rstrip()) for line in app.stdout], daemon=True).start()


def say(line):
    app.stdin.write(line + "\n")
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
    time.sleep(1)
    say("shot " + os.path.join(folder, name + ".ppm"))
    print("shot", name, answer("shot"), flush=True)


try:
    until("the cube is open", lambda state: "tabs=1 " in state and "opening=0" in state and "items=1" in state, 90)
    shot("1-open")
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
