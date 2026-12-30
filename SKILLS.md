# POLLUB WLAN Autoconnect

## Campus portal compatibility

The POLLUB PacketFence portal currently supports HTTP only. Keep the login endpoint at `http://packetfence.pollub/signup` until the university provides a verified HTTPS endpoint.

Passwords sent to the portal travel without TLS. The operating system's credential store protects saved passwords on disk. Use a local test server and dummy credentials for automated tests.
