use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=PHONEDRIVER_AGENT_JAR");
    if let Ok(jar) = std::env::var("PHONEDRIVER_AGENT_JAR") {
        assert!(
            Path::new(&jar).is_file(),
            "PHONEDRIVER_AGENT_JAR={jar} is not a file; point it at a built phonedriver-agent.jar (bash android-agent/build.sh makes one) or unset it"
        );
        println!("cargo:rustc-env=PHONEDRIVER_AGENT_JAR={jar}");
        return;
    }

    for key in [
        "ANDROID_HOME",
        "ANDROID_SDK_ROOT",
        "ANDROID_BUILD_TOOLS",
        "ANDROID_PLATFORM",
        "ANDROID_NDK_HOME",
        "ANDROID_NDK_ROOT",
        "ANDROID_NDK_LATEST_HOME",
        "JAVA_HOME",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let agent = Path::new("../../android-agent");
    for source in ["src", "aidl", "jvmti", "build.sh"] {
        println!("cargo:rerun-if-changed={}", agent.join(source).display());
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("agent");
    let jar = out.join("phonedriver-agent.jar");
    let status = Command::new("bash")
        .current_dir(agent)
        .arg("build.sh")
        // On Windows an implicit PATH finds the WSL launcher in System32 before Git Bash.
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("OUT", out)
        .status()
        .expect("run android-agent/build.sh");
    assert!(
        status.success(),
        "android-agent/build.sh failed (its message is above). For a build without Android: cargo build --release -p phonedriver --no-default-features"
    );
    println!("cargo:rustc-env=PHONEDRIVER_AGENT_JAR={}", jar.display());
}
