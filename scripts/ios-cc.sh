#!/bin/bash
# armv7s variant of ~/ios-armv7-builder/tools/cc-wrapper.sh (armv7, ffmpeg/nginx
# era).  Only diff from the proven original: target triple / ld64 -arch are
# armv7s, and the ios-compat archive is not referenced (this repo does not
# vendor tools/sysroot; add it back under scripts/sysroot/overlay if a link
# ever fails on recvmmsg/sendmmsg/__atomic helpers).
#
# Cross compiler driver for CMake/cc-rs on armv7s-apple-ios10.3:
#   * -c/-S/-E (and -M deps) -> clang directly
#   * link -> cctools ld64 (Ubuntu ld64.lld rejects -arch armv7s, and clang's
#     Darwin driver falls back to GNU ld.bfd when no cctools `ld64` exists)
#
# Env:
#   IOS_SYSROOT   SDK path                  (required)
#   IOS_LD64      x86_64-apple-darwin*-ld   (required)
#   IOS_STUBDIR   dir holding libSystem.tbd (required)
set -u

REAL_CLANG="${REAL_CLANG:-clang}"
SYSROOT="${IOS_SYSROOT:?IOS_SYSROOT not set}"
LD64="${IOS_LD64:?IOS_LD64 not set}"
STUBDIR="${IOS_STUBDIR:?IOS_STUBDIR not set}"

# Response-file expansion (see cc-wrapper.sh 2026-11-24 note: E2BIG).
ARGS=()
for a in "$@"; do
  if [ "${a#@}" != "$a" ] && [ -f "${a#@}" ]; then
    for r in $(cat "${a#@}"); do ARGS+=("$r"); done
  else
    ARGS+=("$a")
  fi
done
set -- ${ARGS[@]+"${ARGS[@]}"}

mode_compile=0
mode_dep=0
for a in "$@"; do case "$a" in -c|-S|-E) mode_compile=1;; -M|-MM|-MD|-MMD) mode_dep=1;; esac; done

TGT=(-target armv7s-apple-ios10.3 -isysroot "$SYSROOT")

# Dependency-scan invocations pass through untouched (see cc-wrapper.sh).
if [ $mode_dep = 1 ]; then
  exec "$REAL_CLANG" "${TGT[@]}" "$@"
fi

FRAMEWORKS=()
OUTPUT=a.out; HAS_OUTPUT=0; IS_BUNDLE=0
SRCS=(); OBJS=(); CFLAGS=(); LDARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    -c|-S|-E) CFLAGS+=("$1") ;;
    -Wl,--start-group|-Wl,--end-group) ;;
    -Wl,*) IFS=, read -r -a _wl <<< "${1#-Wl,}"
            for _f in "${_wl[@]}"; do LDARGS+=("$_f"); done ;;
    -o) shift; OUTPUT="$1"; HAS_OUTPUT=1 ;;
    *.c|*.cpp|*.cc|*.cxx|*.m|*.mm|*.s|*.S) SRCS+=("$1") ;;
    *.o) [ $mode_compile -eq 1 ] && CFLAGS+=("$1") || OBJS+=("$1") ;;
    *.a|*.dylib|*.tbd) OBJS+=("$1") ;;
    -shared|-dynamiclib) LDARGS+=("-dylib") ;;
    -bundle) LDARGS+=("-bundle"); IS_BUNDLE=1 ;;
    -static) ;;
    -pie) LDARGS+=("-pie") ;;
    -rdynamic) ;;
    -L*) LDARGS+=("$1") ;;
    -F*) CFLAGS+=("$1"); LDARGS+=("$1") ;;
    -lSystem|-lc|-lm|-lpthread|-lutil|-lresolv|-ldl|-lrt|-lintl|\
-lpanel|-lform|-ltinfo|-lncurses|-lncursesw|-latomic|-lgcc_s|-lgcc)
        ;;
    -levent|-levent_core|-levent_extra)
        LDARGS+=("-L${IOS_PREFIX:-/nonexistent}/lib" "$1") ;;
    -l*) LDARGS+=("$1") ;;
    -framework) FRAMEWORKS+=("-framework" "$2"); shift 2; continue ;;
    -isysroot*) [ "$1" = "-isysroot" ] && shift ;;
    -I*|-isystem*) CFLAGS+=("$1") ;;
    -target*|--target*) ;;
    -arch*) ;;
    -platform_version*|-mlinker-version*) ;;
    *) CFLAGS+=("$1") ;;
  esac
  shift
done

if [ -z "$OUTPUT" ] || [ "$OUTPUT" = a.out ]; then
  if [ $mode_compile -eq 1 ] && [ ${#SRCS[@]} -eq 1 ]; then OUTPUT="${SRCS[0]%.*}.o"
  elif [ ${#SRCS[@]} -eq 1 ]; then OUTPUT="${SRCS[0]%.*}"
  else OUTPUT=a.out; fi
fi

if [ $mode_compile -eq 1 ]; then
  if [ $HAS_OUTPUT -eq 1 ]; then
    exec "$REAL_CLANG" "${TGT[@]}" "${CFLAGS[@]}" "${SRCS[@]}" -o "$OUTPUT"
  else
    exec "$REAL_CLANG" "${TGT[@]}" "${CFLAGS[@]}" "${SRCS[@]}"
  fi
fi

for src in "${SRCS[@]:-}"; do
  [ -z "$src" ] && continue
  obj="${src%.*}.o"
  "$REAL_CLANG" "${TGT[@]}" "${CFLAGS[@]}" -c "$src" -o "$obj" || exit 1
  OBJS+=("$obj")
done

# A link invocation with zero inputs must FAIL, not silently succeed:
# cc-rs probes the compiler with bare "-?" and infers "accepts MSVC-style
# flags" from a zero exit (x-ld64 with no input files exits 0) — misrouting
# every compile into MSVC mode (-nologo /Fo ...).  2026-12-02, lexe/ring.
if [ ${#OBJS[@]} -eq 0 ]; then
  echo "ios-cc.sh: link invocation with no input objects/sources; refusing" >&2
  exit 1
fi

EXTRA=()
if [ "${#FRAMEWORKS[@]}" -gt 0 ]; then
  EXTRA+=("-F$HOME/ios-tool/Frameworks" "${FRAMEWORKS[@]}")
fi

export LD_LIBRARY_PATH="$HOME/ios-tool/x-libdispatch/lib:$HOME/ios-tool/x-tapi/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

ENTRY=(-e _main)
if [ "$IS_BUNDLE" = 1 ]; then ENTRY=(); fi

exec "$LD64" -arch armv7s -platform_version ios 10.3 10.3 \
  -undefined dynamic_lookup -L"$STUBDIR" -lSystem \
  "${ENTRY[@]}" -o "$OUTPUT" "${OBJS[@]}" "${EXTRA[@]}" "${LDARGS[@]}"
