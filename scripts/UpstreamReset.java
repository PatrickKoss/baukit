import java.io.IOException;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Checks a forwarder whose upstream resets every connection: each client sees its connection end,
 * and the forwarder closes its descriptors. Arguments: the port of the forwarder, the port of its
 * upstream, the pid of the forwarder.
 */
class UpstreamReset {
  static final int CONNECTIONS = 20;
  static final int CLIENT_TIMEOUT_MILLIS = 5_000;
  static final int POLLS = 300;
  static final int POLL_MILLIS = 100;

  public static void main(String[] arguments) throws Exception {
    int forwarder = Integer.parseInt(arguments[0]);
    var descriptors = Path.of("/proc", arguments[2], "fd");
    try (var upstream = new ServerSocket(Integer.parseInt(arguments[1]))) {
      Thread.startVirtualThread(() -> resetEveryConnection(upstream));
      waitForListener(forwarder);
      exchange(forwarder);
      Thread.sleep(POLL_MILLIS);
      long before = count(descriptors);
      for (int connection = 0; connection < CONNECTIONS; connection++) {
        exchange(forwarder);
      }
      waitForDescriptors(descriptors, before);
    }
    System.out.println("trace-net: a reset by the upstream ends the client connection");
  }

  static void resetEveryConnection(ServerSocket upstream) {
    while (!upstream.isClosed()) {
      try (var connection = upstream.accept()) {
        connection.getInputStream().read();
        connection.setSoLinger(true, 0);
      } catch (IOException error) {
        System.err.println("upstream: " + error);
      }
    }
  }

  static void waitForListener(int port) throws Exception {
    for (int poll = 0; ; poll++) {
      try (var probe = new Socket("127.0.0.1", port)) {
        return;
      } catch (IOException error) {
        if (poll == POLLS) {
          throw error;
        }
        Thread.sleep(POLL_MILLIS);
      }
    }
  }

  static void exchange(int port) throws IOException {
    try (var client = new Socket("127.0.0.1", port)) {
      client.setSoTimeout(CLIENT_TIMEOUT_MILLIS);
      client.getOutputStream().write('x');
      if (client.getInputStream().read() != -1) {
        throw new IOException("the upstream sent nothing, but the client read a byte");
      }
    }
  }

  static void waitForDescriptors(Path descriptors, long expected) throws Exception {
    for (int poll = 0; count(descriptors) > expected; poll++) {
      if (poll == POLLS) {
        throw new IllegalStateException(
            count(descriptors) + " descriptors are open, " + expected + " at the start");
      }
      Thread.sleep(POLL_MILLIS);
    }
  }

  static long count(Path directory) throws IOException {
    try (var entries = Files.list(directory)) {
      return entries.count();
    }
  }
}
