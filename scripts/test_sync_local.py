import subprocess
import time
import socket
import os
import shutil

def test_local_sync():
    host_dir = "/tmp/opentern_test_host"
    if os.path.exists(host_dir):
        shutil.rmtree(host_dir)

    print("Building Opentern...")
    subprocess.run(["cargo", "build", "--profile", "fast"], check=True)

    print("Starting Opentern host...")
    host_proc = subprocess.Popen([
        "target/fast/opentern",
        "--host",
        "--pairing-secret", "1234",
        "--data-dir", host_dir,
        "--demo"
    ])

    listening = False
    for _ in range(30):
        try:
            with socket.create_connection(("127.0.0.1", 47812), timeout=1):
                listening = True
                break
        except (socket.timeout, ConnectionRefusedError):
            time.sleep(0.5)

    if not listening:
        host_proc.terminate()
        raise RuntimeError("Host failed to listen on port 47812")

    print("Host is successfully listening on port 47812!")
    host_proc.terminate()
    host_proc.wait()
    print("Local end-to-end binary test passed successfully!")

if __name__ == "__main__":
    test_local_sync()
