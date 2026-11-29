import SwiftUI

/// A form with one control of each kind a `set` fills; each change is one `form` event with the field and value.
struct FormScreen: View {
    private static let start: Date = {
        var parts = DateComponents()
        (parts.year, parts.month, parts.day) = (2026, 1, 15)
        return Calendar(identifier: .gregorian).date(from: parts) ?? Date()
    }()

    @State private var name = ""
    @State private var email = false
    @State private var volume = 30.0
    @State private var plan = "Free"
    @State private var size = "Medium"
    @State private var date = start
    @State private var birthday = start
    @State private var alarm = start.addingTimeInterval(9 * 3600)

    private static func day(_ value: Date) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter.string(from: value)
    }

    private static func time(_ value: Date) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "HH:mm"
        return formatter.string(from: value)
    }

    private func log(_ field: String, _ value: Any) {
        Log.event("form", ["field": field, "value": value])
    }

    var body: some View {
        Form {
            TextField("Name", text: $name).accessibilityIdentifier("form.name")
            Toggle("Email me", isOn: $email).accessibilityIdentifier("form.email")
            Slider(value: $volume, in: 0...100, step: 1) { Text("Volume") } onEditingChanged: { editing in
                if !editing { log("volume", Int(volume)) }
            }
            .accessibilityIdentifier("form.volume")
            Picker("Plan", selection: $plan) {
                ForEach(["Free", "Pro", "Team"], id: \.self) { Text($0) }
            }
            .pickerStyle(.segmented)
            .accessibilityIdentifier("form.plan")
            Picker("Size", selection: $size) {
                ForEach(["Small", "Medium", "Large"], id: \.self) { Text($0) }
            }
            .pickerStyle(.menu)
            .accessibilityIdentifier("form.size")
            DatePicker("Date", selection: $date, displayedComponents: .date)
                .datePickerStyle(.compact)
                .accessibilityIdentifier("form.date")
            DatePicker("Birthday", selection: $birthday, displayedComponents: .date)
                .datePickerStyle(.wheel)
                .accessibilityIdentifier("form.birthday")
            DatePicker("Alarm", selection: $alarm, displayedComponents: .hourAndMinute)
                .datePickerStyle(.wheel)
                .accessibilityIdentifier("form.alarm")
        }
        .onChange(of: name) { _, value in log("name", value) }
        .onChange(of: email) { _, value in log("email", value) }
        .onChange(of: plan) { _, value in log("plan", value) }
        .onChange(of: size) { _, value in log("size", value) }
        .onChange(of: date) { _, value in log("date", Self.day(value)) }
        .onChange(of: birthday) { _, value in log("birthday", Self.day(value)) }
        .onChange(of: alarm) { _, value in log("alarm", Self.time(value)) }
    }
}
