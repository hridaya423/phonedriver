import SwiftUI
import UIKit

/// A chat composer held above the keyboard by the keyboard layout guide: a field and a Send button in the row the
/// keyboard's own bar (predictions, AutoFill) also uses (decision D322). `quiet` turns autocorrection and spell
/// checking off, so the keyboard shows no bar and the composer sits directly above the keys.
struct ComposerScreen: UIViewControllerRepresentable {
    var quiet: Bool

    func makeUIViewController(context: Context) -> UIViewController { ComposerController(quiet: quiet) }
    func updateUIViewController(_ controller: UIViewController, context: Context) {}
}

final class ComposerController: UIViewController {
    private let quiet: Bool
    private let field = UITextField()

    init(quiet: Bool) {
        self.quiet = quiet
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not from a nib") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        field.placeholder = "Message"
        field.borderStyle = .roundedRect
        field.accessibilityIdentifier = "composer.field"
        if quiet {
            field.autocorrectionType = .no
            field.spellCheckingType = .no
        }
        let send = UIButton(type: .system)
        send.setTitle("Send", for: .normal)
        send.accessibilityIdentifier = "composer.send"
        send.addAction(UIAction { [weak self] _ in
            Log.event("send", ["text": self?.field.text ?? ""])
        }, for: .touchUpInside)
        let row = UIStackView(arrangedSubviews: [field, send])
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            row.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
            row.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -4),
            row.heightAnchor.constraint(equalToConstant: 36),
        ])
    }
}

/// A number pad with a SwiftUI keyboard toolbar holding Done, which is how many apps close it (decision D945).
/// As `numpad` the testbed's tab bar lies under the toolbar; as `numpadalone` nothing does.
struct NumberPadScreen: View {
    @State private var amount = ""
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            Form {
                TextField("Amount", text: $amount)
                    .keyboardType(.numberPad)
                    .focused($focused)
                    .accessibilityIdentifier("numpad.amount")
            }
            .toolbar {
                ToolbarItemGroup(placement: .keyboard) {
                    Spacer()
                    Button("Done") {
                        Log.event("done", ["text": amount])
                        focused = false
                    }
                    .accessibilityIdentifier("numpad.done")
                }
            }
        }
    }
}

/// A field whose `inputAccessoryView` is a toolbar holding Done: the toolbar is drawn above the keys in a window of
/// the keyboard's, but it is the app's control (decision D322). `plain` makes the accessory a bare view with a Done
/// button down to its lower edge and turns the keyboard's bar off, so the button ends where the keys begin.
struct AccessoryScreen: UIViewRepresentable {
    var plain: Bool

    func makeUIView(context: Context) -> UIView {
        let view = UIView()
        let field = UITextField()
        field.placeholder = "Note"
        field.borderStyle = .roundedRect
        field.accessibilityIdentifier = "accessory.field"
        let tapped = UIAction(title: "Done") { [weak field] _ in
            Log.event("done", ["text": field?.text ?? ""])
            field?.resignFirstResponder()
        }
        if plain {
            field.autocorrectionType = .no
            field.spellCheckingType = .no
            let row = UIView(frame: CGRect(x: 0, y: 0, width: 402, height: 44))
            row.backgroundColor = .secondarySystemBackground
            let done = UIButton(type: .system, primaryAction: tapped)
            done.accessibilityIdentifier = "accessory.done"
            done.frame = CGRect(x: 300, y: 0, width: 90, height: 44)
            done.autoresizingMask = [.flexibleLeftMargin]
            row.addSubview(done)
            field.inputAccessoryView = row
        } else {
            let bar = UIToolbar(frame: CGRect(x: 0, y: 0, width: 402, height: 44))
            let done = UIBarButtonItem(primaryAction: tapped)
            done.accessibilityIdentifier = "accessory.done"
            bar.items = [UIBarButtonItem(systemItem: .flexibleSpace), done]
            field.inputAccessoryView = bar
        }
        field.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(field)
        NSLayoutConstraint.activate([
            field.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            field.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
            field.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 40),
        ])
        return view
    }

    func updateUIView(_ view: UIView, context: Context) {}
}
