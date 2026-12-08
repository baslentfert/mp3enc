plugins {
    kotlin("jvm")
    application
}

kotlin {
    jvmToolchain(17)
    compilerOptions {
        allWarningsAsErrors.set(true)
    }
}

dependencies {
    implementation(project(":lib"))
}

application {
    applicationName = "mp3enc-kt"
    mainClass.set("mp3enc.cli.MainKt")
}

// Self-contained jar: java -jar cli/build/libs/mp3enc-kt.jar …
tasks.register<Jar>("fatJar") {
    group = "build"
    description = "Builds a runnable jar with the library and the Kotlin runtime."
    archiveFileName.set("mp3enc-kt.jar")
    manifest { attributes["Main-Class"] = "mp3enc.cli.MainKt" }
    duplicatesStrategy = DuplicatesStrategy.EXCLUDE
    from(sourceSets.main.get().output)
    dependsOn(configurations.runtimeClasspath)
    from({ configurations.runtimeClasspath.get().filter { it.name.endsWith(".jar") }.map { zipTree(it) } })
}
