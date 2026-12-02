`calls.dex` holds the shape of the calls the Compose compiler writes into a debug build: a group's key as a constant, then its source information as a string. `src` is the source. Rebuild it from this folder with build-tools 37.0.0:

    javac -source 1.8 -target 1.8 -Xlint:-options -d out $(find src -name '*.java')
    d8 --min-api 26 --release --output . $(find out -name '*.class')
    mv classes.dex calls.dex
