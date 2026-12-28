import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    kotlin("jvm") version "2.5.0"
    id("com.gradleup.shadow") version "9.6.1"
}

// The parsers this bridge is built with. Newer ones are taken at runtime from the signed bundle the
// same project publishes, so this only has to move when the contract version does.
val parsersRevision = "df7873874d"

dependencies {
    implementation("com.github.Kotatsu-Redo:kotatsu-parsers-redo:$parsersRevision")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    implementation("com.squareup.okhttp3:okhttp:5.1.0")
    implementation("com.squareup.okio:okio:3.16.0")
    implementation("org.json:json:20240303")
    implementation("androidx.collection:collection:1.5.0")
    implementation("org.jsoup:jsoup:1.21.2")
    // Descrambling redraws a page, and most pages are WebP, which the JDK cannot read.
    implementation("com.twelvemonkeys.imageio:imageio-webp:3.12.0")
    // Published bundles are dex, for Android. This turns them back into classes for the JVM.
    implementation("de.femtopedia.dex2jar:dex-translator:2.4.39")
    runtimeOnly("org.slf4j:slf4j-nop:2.0.17")

    testImplementation(kotlin("test"))
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
        freeCompilerArgs.addAll(
            "-opt-in=org.koitharu.kotatsu.parsers.InternalParsersApi",
            "-opt-in=org.koitharu.kotatsu.parsers.DirectParsersAccess",
        )
    }
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

tasks.test {
    useJUnitPlatform()
}

tasks.shadowJar {
    archiveFileName.set("otaku-bridge.jar")
    destinationDirectory.set(layout.projectDirectory.dir("dist"))
    mergeServiceFiles()
    manifest { attributes("Main-Class" to "otaku.bridge.MainKt") }
}

tasks.assemble { dependsOn(tasks.shadowJar) }
