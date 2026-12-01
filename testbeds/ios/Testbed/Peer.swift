import SwiftUI
import Foundation

// A Simulator shares its Mac's loopback: tunnels on the Mac join these two ports to another device (decision D347).
final class PeerLink: ObservableObject {
    static let shared = PeerLink()
    static let listenPort: UInt16 = 7100
    static let sendPort: UInt16 = 7101

    @Published private(set) var got: [String] = []
    @Published private(set) var status = ""
    private var listening = false

    func listen() {
        guard !listening else { return }
        listening = true
        let server = socket(AF_INET, SOCK_STREAM, 0)
        var yes: Int32 = 1
        setsockopt(server, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        var address = Self.address(Self.listenPort)
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(server, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, Darwin.listen(server, 16) == 0 else {
            Log.event("peer_listen_failed", ["errno": errno])
            close(server)
            listening = false
            return
        }
        Thread.detachNewThread { [weak self] in
            while true {
                let client = accept(server, nil, nil)
                if client < 0 { continue }
                Self.timeout(client)
                if let line = Self.readLine(client) {
                    Log.event("peer_got", ["text": line])
                    DispatchQueue.main.async { self?.got.append(line) }
                    _ = Self.write(client, "ok\n")
                }
                close(client)
            }
        }
    }

    func send(_ text: String, then done: @escaping (Bool) -> Void) {
        DispatchQueue.global().async {
            let sent = Self.deliver(text)
            Log.event(sent ? "peer_sent" : "peer_send_failed", ["text": text])
            DispatchQueue.main.async {
                self.status = sent ? "Sent" : "Not sent"
                done(sent)
            }
        }
    }

    private static func deliver(_ text: String) -> Bool {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        defer { close(fd) }
        timeout(fd)
        var address = Self.address(sendPort)
        let connected = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0, write(fd, text + "\n") else { return false }
        return readLine(fd) == "ok"
    }

    private static func address(_ port: UInt16) -> sockaddr_in {
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = port.bigEndian
        address.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        return address
    }

    private static func timeout(_ fd: Int32) {
        var limit = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size))
    }

    private static func write(_ fd: Int32, _ text: String) -> Bool {
        let bytes = Array(text.utf8)
        return Darwin.write(fd, bytes, bytes.count) == bytes.count
    }

    private static func readLine(_ fd: Int32) -> String? {
        var line = [UInt8]()
        var byte: UInt8 = 0
        while Darwin.read(fd, &byte, 1) == 1 {
            if byte == 0x0A { return String(decoding: line, as: UTF8.self) }
            line.append(byte)
        }
        return nil
    }
}

struct PeerScreen: View {
    @ObservedObject private var link = PeerLink.shared
    @State private var message = ""

    var body: some View {
        Form {
            TextField("Message", text: $message).accessibilityIdentifier("peer.message")
            Button("Send to peer") {
                let text = message
                link.send(text) { sent in if sent { message = "" } }
            }
            .accessibilityIdentifier("peer.send")
            Text(link.status).accessibilityIdentifier("peer.status")
            Section("Received") {
                ForEach(Array(link.got.enumerated()), id: \.offset) { _, line in Text(line) }
            }
        }
        .onAppear { link.listen() }
    }
}
