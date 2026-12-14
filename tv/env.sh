# Source this to get the Samsung Emscripten (fastcomp) and Tizen CLI on PATH.
# Everything lives in ../.devtools; nothing is installed system-wide.
_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
_D="$_ROOT/.devtools"
_E="$_D/samsung-emsdk/emscripten-release-bundle/emsdk"
export EM_CONFIG="$_E/.emscripten"
export EM_CACHE="$_D/samsung-emsdk/cache"
# emcc 1.39 needs distutils (setuptools shim) and libxml2.so.2 (compat link).
export PATH="$_D/venv-emsdk/bin:$_E/fastcomp/emscripten:$_E/node/12.9.1_64bit/bin:$_D/tizen-studio/tools/ide/bin:$_D/tizen-studio/tools:$_D/shims:$PATH"
export LD_LIBRARY_PATH="$_D/compat-lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export JAVA_HOME="$_D/jdk"
