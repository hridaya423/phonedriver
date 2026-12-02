`views.apk` is `aapt2 compile --dir res -o res.zip` and `aapt2 link res.zip` of this folder (build-tools 37.0.0, `-I android.jar --min-sdk-version 26`). The tests read its layouts and resource table.
