set -e
# libGL.so.1 belongs to libglvnd, which depends on the virtual opengl-driver (mesa or nvidia-utils)
python3 -c 'import ctypes; ctypes.CDLL("libGL.so.1"); open("result.txt", "w").write("libGL.so.1 loaded\n")'
