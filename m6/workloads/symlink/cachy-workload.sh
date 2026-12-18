set -e
# libnssckbi.so is a symlink owned by nss whose target belongs to libp11-kit
python3 -c 'import ctypes; ctypes.CDLL("libnssckbi.so"); open("result.txt", "w").write("libnssckbi.so loaded\n")'
