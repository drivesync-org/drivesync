#!/bin/sh
# Gives the interface the libraries and data of the extension without exposing them
# to the rest of the application. Qt finds its plugins through libexec/qt.conf.
root=/app/ui/Plasma
export LD_LIBRARY_PATH="$root/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export XDG_DATA_DIRS="$root/share${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
exec "$root/libexec/drivesync-plasma" "$@"
