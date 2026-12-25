#!/bin/bash
# usage: resave.sh orca|bambu|anycubic FILE.3mf : opens a copy in an isolated session, saves it in place as FILE.APP.3mf
set -u
app=$1 file=$(realpath "$2") folder=$(dirname "$(realpath "$2")") lock=${SLICE_LOCK:?set SLICE_LOCK to the shared lock file}
case $app in
  orca) id=com.orcaslicer.OrcaSlicer click=336,118 ;;
  bambu) id=com.bambulab.BambuStudio click=336,114 ;;
  anycubic) id=com.anycubic.AnycubicSlicer click=171,114 ;;
  *) echo "unknown app"; exit 2 ;;
esac
[ "$(awk '/MemAvailable/{print int($2/1048576)}' /proc/meminfo)" -ge 12 ] || { echo "less than 12 GB free"; exit 8; }
output=${file%.3mf}.$app.3mf
home=$folder/home-$app
run=$folder/run
rm -rf "$home" "$run"; mkdir -p "$home" "$run"; chmod 700 "$run"
if [ -d "${SEED:-}/$id" ]; then mkdir -p "$home/.var/app"; cp -r "$SEED/$id" "$home/.var/app/"; fi
cp "$file" "$output"
export REAL_RUNTIME=${XDG_RUNTIME_DIR:-/run/user/$(id -u)} RUN=$run FOLDER=$folder APP_HOME=$home APP=$id OUTPUT=$output WAIT=${WAIT:-60} NAME=$app CLICK=$click
exec 9>"$lock"
flock -w 1800 9 || exit 9
systemd-run --user --scope -q --expand-environment=no -p MemoryMax=8G -p MemorySwapMax=1G xvfb-run -a -s "-screen 0 1600x1000x24 -nolisten tcp" bash -c '
  export HOME=$APP_HOME XDG_RUNTIME_DIR=$RUN
  unset XDG_DATA_HOME XDG_CONFIG_HOME XDG_CACHE_HOME WAYLAND_DISPLAY
  before=$(stat -c %Y.%s "$OUTPUT")
  dbus-run-session -- flatpak run --die-with-parent --unshare=network --nosocket=wayland --nosocket=fallback-x11 --socket=x11 --nosocket=pulseaudio --nodevice=all --device=dri \
    --nofilesystem=home --nofilesystem=/mnt --nofilesystem=/media --nofilesystem=/run/media --nofilesystem=xdg-run/gvfs --filesystem="$FOLDER" \
    --env=LIBGL_ALWAYS_SOFTWARE=1 --env=GDK_BACKEND=x11 --env=LANG=en_US.UTF-8 --env=LC_ALL=en_US.UTF-8 $APP "$OUTPUT" >"$APP_HOME/log.txt" 2>&1 9>&- &
  running=$!
  manager() { XDG_RUNTIME_DIR=$REAL_RUNTIME DBUS_SESSION_BUS_ADDRESS=unix:path=$REAL_RUNTIME/bus systemctl --user "$@"; }
  limit_app() {
    for process in /proc/[0-9]*; do
      tr "\0" "\n" 2>/dev/null <"$process/cmdline" | grep -qxF "$OUTPUT" || continue
      tr "\0" "\n" 2>/dev/null <"$process/environ" | grep -qxF "HOME=$APP_HOME" || continue
      scope=$(sed "s#.*/##" "$process/cgroup" 2>/dev/null)
      case $scope in
        "app-flatpak-$APP-"*.scope) manager set-property --runtime "$scope" MemoryMax=8G MemorySwapMax=1G || return 1 ;;
        *) continue ;;
      esac
      [ "$(manager show "$scope" -p MemoryMax --value)" = 8589934592 ] && { echo "memory limit set on $scope"; return 0; }
    done
    return 1
  }
  limited=no
  for second in 1 2 3 4 5 6 7 8; do limit_app && { limited=yes; break; }; sleep 1; done
  if [ "$limited" = no ]; then
    echo "could not limit the memory of the app, stopping"
    kill $running; wait $running 2>/dev/null
    exit 7
  fi
  sleep "$WAIT"
  import -window root "$FOLDER/$NAME-opened.png"
  for attempt in $(seq 1 20); do
    dialogs=0
    for window in $(xdotool search --onlyvisible --name ".*" 2>/dev/null); do
      eval "$(xdotool getwindowgeometry --shell "$window" 2>/dev/null | grep -E "^(WIDTH|HEIGHT)=")"
      if [ "${WIDTH:-0}" -gt 300 ] && [ "$WIDTH" -lt 1150 ] && [ "${HEIGHT:-0}" -gt 100 ] && [ "$HEIGHT" -lt 700 ]; then
        dialogs=$((dialogs + 1))
        xdotool windowfocus "$window" key --clearmodifiers Return
        sleep 2
      fi
    done
    if [ "$dialogs" = 0 ]; then
      if [ "$NAME" = bambu ] && [ "$attempt" = 4 ]; then
        echo "nothing to save: adding an empty plate"
        xdotool mousemove 868 200 click 1
        sleep 3
      fi
      xdotool mousemove ${CLICK%,*} ${CLICK#*,} click 1
    fi
    sleep 6
    [ "$(stat -c %Y.%s "$OUTPUT")" != "$before" ] && break
  done
  sleep 8
  import -window root "$FOLDER/$NAME-saved.png"
  [ "$(stat -c %Y.%s "$OUTPUT")" != "$before" ] && echo saved || echo "not saved, see the screenshots"
  kill $running; wait $running 2>/dev/null
  sleep 1
  for process in /proc/[0-9]*; do
    tr "\\0" " " 2>/dev/null <"$process/cmdline" | grep -qF "$RUN/.flatpak-helper/" && kill "${process#/proc/}"
  done
  fusermount3 -u "$RUN/doc"; fusermount3 -u "$RUN/gvfs"
'
