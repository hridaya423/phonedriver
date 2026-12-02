import SwiftUI

/// A sign-up form that logs each field exactly as it arrived, valid or not, for the persona runs to be counted against.
struct RegisterScreen: View {
    @State private var name = ""
    @State private var email = ""
    @State private var birthday = ""
    @State private var bio = ""
    @State private var status = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Register").font(.title)
            TextField("Full name", text: $name).textFieldStyle(.roundedBorder)
            TextField("Email", text: $email).textFieldStyle(.roundedBorder)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            TextField("Birthday", text: $birthday).textFieldStyle(.roundedBorder)
            TextField("About you", text: $bio).textFieldStyle(.roundedBorder)
            Button("Create profile") {
                let valid = email.range(of: #"^[^@\s]+@[^@\s.]+(\.[^@\s.]+)+$"#, options: .regularExpression) != nil
                status = valid ? "Profile created" : "Check your email"
                Log.event("register", ["name": name, "email": email, "birthday": birthday, "bio": bio, "valid": valid])
            }
            Text(status)
            Spacer()
        }
        .padding(16)
    }
}

/// Taps that change no text: a button that does nothing and one that counts.
struct NoChangeScreen: View {
    @State private var worked = 0

    var body: some View {
        VStack(spacing: 24) {
            Text("Dead")
                .frame(width: 220, height: 56)
                .background(Color.gray.opacity(0.25))
                .cornerRadius(8)
                .accessibilityAddTraits(.isButton)
                .onTapGesture { Log.event("nochange", ["tap": "dead"]) }
            Text(worked == 0 ? "Works" : "Works \(worked)")
                .frame(width: 220, height: 56)
                .background(Color.gray.opacity(0.25))
                .cornerRadius(8)
                .accessibilityAddTraits(.isButton)
                .onTapGesture {
                    worked += 1
                    Log.event("nochange", ["tap": "works"])
                }
            Spacer()
        }
        .padding(.top, 40)
        .frame(maxWidth: .infinity)
    }
}
