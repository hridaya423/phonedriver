import Network
import SwiftUI

/// The `net` screen: buttons that send requests to a server inside this app on 127.0.0.1, which answers 200, 404, 422,
/// after 3 s, or never (the client gives up after 4 s). The server logs each answer as a `net` event; the client logs
/// the end of each as `net_client`.
final class NetServer {
    static let shared = NetServer()
    private let queue = DispatchQueue(label: "dev.phonedriver.testbed.net")
    private var listener: NWListener?
    private(set) var port: UInt16 = 0
    private let ready = DispatchSemaphore(value: 0)

    func start() -> UInt16 {
        if let _ = listener { return port }
        let params = NWParameters.tcp
        params.requiredInterfaceType = .loopback
        guard let l = try? NWListener(using: params, on: .any) else { return 0 }
        l.stateUpdateHandler = { [weak self] state in
            if case .ready = state { self?.port = l.port?.rawValue ?? 0; self?.ready.signal() }
        }
        l.newConnectionHandler = { [weak self] c in self?.serve(c) }
        listener = l
        l.start(queue: queue)
        _ = ready.wait(timeout: .now() + 3)
        return port
    }

    private func serve(_ c: NWConnection) {
        c.start(queue: queue)
        c.receive(minimumIncompleteLength: 1, maximumLength: 16384) { [weak self] data, _, _, _ in
            guard let self, let data, let text = String(data: data, encoding: .utf8) else { c.cancel(); return }
            let first = text.split(separator: "\r\n", maxSplits: 1).first.map(String.init) ?? ""
            let parts = first.split(separator: " ").map(String.init)
            let method = parts.first ?? "GET"
            let target = parts.count > 1 ? parts[1] : "/"
            var path = target.split(separator: "?", maxSplits: 1).first.map(String.init) ?? "/"
            var status = 204
            var delay = 0.0
            if path == "/api/orders" { status = 200 }
            else if path == "/api/address" { status = 422 }
            else if path == "/api/sync" { status = 200; delay = 3 }
            else if path == "/api/ping" {
                Log.event("net", ["method": method, "path": path])
                return
            }
            else if path.hasPrefix("/api/code/") { status = 401; path = "/api/code" }
            else if path == "/api/missing" { status = 404 }
            else if path == "/api/old" { status = 302 }
            else if path == "/api/new" { status = 200 }
            self.queue.asyncAfter(deadline: .now() + delay) {
                let location = status == 302 ? "Location: /api/new\r\n" : ""
                let head = "HTTP/1.1 \(status) X\r\nContent-Type: application/json\r\n\(location)Content-Length: 2\r\nConnection: close\r\n\r\n{}"
                c.send(content: head.data(using: .utf8), completion: .contentProcessed { _ in
                    Log.event("net", ["method": method, "path": path, "status": status])
                    c.cancel()
                })
            }
        }
    }
}

/// Sends the screen's requests, to the server in this app or, with the launch argument `-netbase http://<host>:<port>` or the text of the Server field, to
/// `netserver.py`; with `-netauto 1` the screen sends `GET /api/orders` every 2 s.
enum NetClient {
    private static let session: URLSession = {
        let c = URLSessionConfiguration.ephemeral
        c.timeoutIntervalForRequest = 4
        return URLSession(configuration: c)
    }()

    static var typedBase = ""

    static func send(_ method: String, _ path: String, host: String = "127.0.0.1", done: ((Int) -> Void)? = nil) {
        let base = typedBase.isEmpty ? UserDefaults.standard.string(forKey: "netbase") : typedBase
        let address = path.hasPrefix("https://") ? path : (base ?? "http://\(host):\(NetServer.shared.start())") + path
        guard let url = URL(string: address) else { return }
        var request = URLRequest(url: url)
        request.httpMethod = method
        session.dataTask(with: request) { _, response, error in
            let status = (response as? HTTPURLResponse)?.statusCode ?? 0
            Log.event("net_client", ["method": method, "status": status, "error": (error as NSError?)?.code ?? 0])
            done?(status)
        }.resume()
    }
}

struct NetScreen: View {
    @State private var out = ""
    @State private var code = ""
    @State private var server = ""
    private let port = NetServer.shared.start()

    private func go(_ method: String, _ path: String, host: String = "127.0.0.1") {
        NetClient.send(method, path, host: host) { status in
            DispatchQueue.main.async {
                if status == 200 && path == "/api/orders" { out = "3 orders" }
                if status == 200 && path == "/api/sync" { out = "Synced" }
            }
        }
    }

    var body: some View {
        VStack(spacing: 12) {
            Text("Network").font(.title)
            TextField("Server", text: $server).textFieldStyle(.roundedBorder).padding(.horizontal)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .onChange(of: server) { _, v in NetClient.typedBase = v }
                .accessibilityIdentifier("net.server")
            Button("Load orders") { go("GET", "/api/orders") }.accessibilityIdentifier("net.orders")
            Button("Missing page") { go("GET", "/api/missing") }.accessibilityIdentifier("net.missing")
            Button("Save address") { go("POST", "/api/address") }.accessibilityIdentifier("net.address")
            Button("Sync now") { go("POST", "/api/sync") }.accessibilityIdentifier("net.sync")
            Button("Ping server") { go("GET", "/api/ping") }.accessibilityIdentifier("net.ping")
            SecureField("Code", text: $code).textFieldStyle(.roundedBorder).padding(.horizontal)
                .accessibilityIdentifier("net.code")
            Button("Check code") {
                let escaped = code.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? ""
                go("GET", "/api/code/\(escaped)?code=\(escaped)")
            }.accessibilityIdentifier("net.check")
            Button("Moved page") { go("GET", "/api/old") }.accessibilityIdentifier("net.moved")
            Button("Secure ping") { go("GET", "https://httpbin.org/get") }.accessibilityIdentifier("net.secure")
            Button("Quic ping") { go("GET", "https://example.com/") }.accessibilityIdentifier("net.quic")
            Button("Three paths") {
                go("POST", "/api/address")
                go("GET", "/api/missing")
                go("GET", "/api/orders")
            }.accessibilityIdentifier("net.three")
            Button("Both at once") {
                go("POST", "/api/address")
                go("GET", "/api/missing", host: "localhost")
            }.accessibilityIdentifier("net.both")
            Button("Quiet tap") { Log.event("net_quiet") }.accessibilityIdentifier("net.quiet")
            Text(out).accessibilityIdentifier("net.out")
            Spacer()
        }
        .buttonStyle(.bordered)
        .padding()
        .task {
            guard UserDefaults.standard.bool(forKey: "netauto") else { return }
            while !Task.isCancelled {
                NetClient.send("GET", "/api/orders")
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }
}
