#!/bin/bash
# Downloads the programs that ship inside the installers into target/tools/<linux|windows>.
# Versions and checksums are fixed here; change both together.
set -eu
cd "$(dirname "$0")/.."
GH=https://github.com
YTDLP=$GH/yt-dlp/yt-dlp/releases/download/2026.12.12
FF=$GH/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45
DENO=$GH/denoland/deno/releases/download/v2.9.10
case "${1:?linux or windows}" in
  linux)
    X=""; Y=yt-dlp_linux.zip; YS=37490532c844b62736f0625b355ef7af7f9006ffc7a7fcb51a4a0edd07294367
    F=ffmpeg-n9.1-7-gb19b76de55-linux64-lgpl-shared-9.1.tar.xz; FS=aa4a7da5ba80ffa819dd4eed785a40a5b3e28b513d72e48670208ec8f2afbbfc
    D=deno-x86_64-unknown-linux-gnu.zip; DS=8ce63c0f2940d01c56d01c24669876398f2308ace98791f0648e882e09cb2b63 ;;
  windows)
    X=.exe; Y=yt-dlp_win.zip; YS=838224680e56894d2873fad6441c29a6f52641d96f7ecfd03dd3c799be53a9d7
    F=ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip; FS=6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7
    D=deno-x86_64-pc-windows-msvc.zip; DS=a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d ;;
  *) echo "linux or windows" >&2; exit 2 ;;
esac
C=target/tools/cache; O=target/tools/$1
mkdir -p "$C"
get() { # address, file, checksum
  if ! echo "$3  $C/$2" | sha256sum -c --status 2>/dev/null; then
    curl -sSfL --retry 3 -o "$C/$2.part" "$1/$2"
    echo "$3  $C/$2.part" | sha256sum -c --status || { echo "checksum mismatch: $2" >&2; exit 1; }
    mv "$C/$2.part" "$C/$2"
  fi
}
get "$YTDLP" "$Y" "$YS" & A=$!
get "$FF" "$F" "$FS" & B=$!
get "$DENO" "$D" "$DS" & E=$!
wait $A; wait $B; wait $E
T=$(mktemp -d "$C/unpack.XXXX"); trap 'rm -rf "$T"' EXIT
mkdir "$T/ff"
case $F in *.zip) unzip -q "$C/$F" -d "$T/ff" ;; *) tar xJf "$C/$F" -C "$T/ff" ;; esac
R=$(echo "$T"/ff/*)
rm -rf "$O"; mkdir -p "$O/ffmpeg/bin"
# The unpacked form starts much faster than the single file, which unpacks itself every time.
mkdir "$O/yt-dlp"; unzip -q "$C/$Y" -d "$O/yt-dlp"
[ "$1" = windows ] || { mv "$O/yt-dlp/yt-dlp_linux" "$O/yt-dlp/yt-dlp"; chmod 755 "$O/yt-dlp/yt-dlp"; }
basename "$YTDLP" > "$O/yt-dlp/VERSION"
unzip -q "$C/$D" -d "$O"; chmod 755 "$O/deno$X"
install -m 755 "$R/bin/ffmpeg$X" "$R/bin/ffprobe$X" "$O/ffmpeg/bin/"
cp "$R/LICENSE.txt" "$O/ffmpeg/"
if [ "$1" = windows ]; then
  cp "$R"/bin/*.dll "$O/ffmpeg/bin/"
else
  # One real file per library, under the name programs ask for: packages handle links poorly.
  mkdir "$O/ffmpeg/lib"
  for f in "$R"/lib/lib*.so.*.*.*; do
    n=$(basename "$f"); cp -L "$f" "$O/ffmpeg/lib/$(echo "$n" | sed -E 's/(\.so\.[0-9]+).*/\1/')"
  done
fi
cat > "$O/NOTICE.txt" <<N
SwiftGet runs these separate programs, unchanged:
yt-dlp    $YTDLP (GPLv3+ as packaged) - source: $GH/yt-dlp/yt-dlp
FFmpeg    $FF/$F (LGPL) - source: https://git.ffmpeg.org/ffmpeg.git, build: $GH/BtbN/FFmpeg-Builds
Deno      $DENO (MIT) - source: $GH/denoland/deno
N
du -sh "$O"
