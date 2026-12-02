import SQLite3
import SwiftUI

/// Writes of each kind `phonedriver storage` reads: a preference, a SQLite row, a file, a token and a secret note.
struct StorageScreen: View {
    @State private var note = ""
    @State private var status = ""
    @State private var writes = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Storage").font(.title)
            Button("Write pref") {
                let on = !UserDefaults.standard.bool(forKey: "darkMode")
                UserDefaults.standard.set(on, forKey: "darkMode")
                log("pref", "darkMode=\(on)")
            }
            Button("Write row") {
                writes += 1
                log("row", Orders.insert(writes))
            }
            Button("Write file") {
                writes += 1
                let file = Orders.documents.appendingPathComponent("receipt-\(writes).txt")
                try! Data("thanks\n".utf8).write(to: file)
                log("file", file.lastPathComponent)
            }
            Button("Write token") {
                UserDefaults.standard.set(
                    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJlLWJ5dGVz", forKey: "authToken")
                log("token", "authToken")
            }
            SecureField("Note", text: $note).textFieldStyle(.roundedBorder)
            Button("Save note") {
                UserDefaults.standard.set(note, forKey: "note")
                log("note", note.count)
            }
            Text(status)
            Spacer()
        }
        .padding(16)
    }

    private func log(_ write: String, _ detail: Any) {
        status = "wrote \(write)"
        Log.event("storage", ["write": write, "detail": detail])
    }
}

enum Orders {
    static var documents: URL { FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0] }

    /// Inserts one row into `orders.db` and returns the number of rows the table then holds.
    static func insert(_ quantity: Int) -> Int {
        var db: OpaquePointer?
        guard sqlite3_open(documents.appendingPathComponent("orders.db").path, &db) == SQLITE_OK else { return -1 }
        defer { sqlite3_close(db) }
        sqlite3_exec(db, "CREATE TABLE IF NOT EXISTS orders (id INTEGER PRIMARY KEY AUTOINCREMENT, item TEXT, qty INTEGER)", nil, nil, nil)
        sqlite3_exec(db, "INSERT INTO orders (item, qty) VALUES ('tea', \(quantity))", nil, nil, nil)
        var statement: OpaquePointer?
        defer { sqlite3_finalize(statement) }
        guard sqlite3_prepare_v2(db, "SELECT count(*) FROM orders", -1, &statement, nil) == SQLITE_OK,
              sqlite3_step(statement) == SQLITE_ROW else { return -1 }
        return Int(sqlite3_column_int(statement, 0))
    }
}
