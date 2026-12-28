package otaku.bridge

import com.googlecode.d2j.dex.Dex2jar
import org.objectweb.asm.ClassReader
import org.objectweb.asm.ClassVisitor
import org.objectweb.asm.ClassWriter
import org.objectweb.asm.MethodVisitor
import org.objectweb.asm.Opcodes
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipFile
import java.util.zip.ZipOutputStream

/** Turns code built for phones (dex) into a jar this program's Java runs. */
object Dex {

    fun toJar(dex: File, target: File) {
        val raw = File(target.path + ".raw")
        try {
            Dex2jar.from(dex).skipDebug(true).dontSanitizeNames(true).to(raw.toPath())
            addFrames(raw, target)
        } finally {
            raw.delete()
        }
    }

    /**
     * Dex has no stack map frames, and Java refuses classes without them. They are worked out here from the jar
     * alone: nothing in it is loaded or run.
     */
    private fun addFrames(raw: File, target: File) {
        ZipFile(raw).use { zip ->
            val classes = zip.entries().asSequence().filter { it.name.endsWith(".class") }
                .associate { it.name.removeSuffix(".class") to zip.getInputStream(it).use { stream -> stream.readBytes() } }
            val types = Types(classes)
            ZipOutputStream(target.outputStream().buffered()).use { out ->
                for ((name, bytes) in classes) {
                    val writer = object : ClassWriter(COMPUTE_FRAMES or COMPUTE_MAXS) {
                        override fun getCommonSuperClass(type1: String, type2: String) = types.common(type1, type2)
                    }
                    ClassReader(bytes).accept(Calls(writer, types), ClassReader.SKIP_FRAMES)
                    out.putNextEntry(ZipEntry("$name.class"))
                    out.write(writer.toByteArray())
                    out.closeEntry()
                }
            }
        }
    }

    /** Dex does not say that a static or super call goes to an interface; Java wants to be told. */
    private class Calls(next: ClassVisitor, private val types: Types) : ClassVisitor(Opcodes.ASM9, next) {

        override fun visitMethod(
            access: Int, name: String, descriptor: String, signature: String?, exceptions: Array<out String>?,
        ): MethodVisitor = object : MethodVisitor(
            Opcodes.ASM9, super.visitMethod(access, name, descriptor, signature, exceptions),
        ) {
            override fun visitMethodInsn(
                opcode: Int, owner: String, name: String, descriptor: String, isInterface: Boolean,
            ) {
                val plain = opcode == Opcodes.INVOKESTATIC || opcode == Opcodes.INVOKESPECIAL
                super.visitMethodInsn(
                    opcode, owner, name, descriptor, isInterface || plain && types.isInterface(owner),
                )
            }
        }
    }

    private class Types(private val classes: Map<String, ByteArray>) {

        private class Type(val parent: String?, val isInterface: Boolean)

        private val known = HashMap<String, Type?>()

        fun common(a: String, b: String): String {
            if (a == b) return a
            // To the verifier, every interface is as good as Object.
            if (find(a)?.isInterface != false || find(b)?.isInterface != false) return OBJECT
            val parents = parents(a).toSet()
            return parents(b).firstOrNull { it in parents } ?: OBJECT
        }

        fun isInterface(name: String): Boolean = find(name)?.isInterface == true

        private fun parents(name: String) = generateSequence(name) { find(it)?.parent }

        private fun find(name: String): Type? = known.getOrPut(name) {
            val bytes = classes[name]
                ?: ClassLoader.getPlatformClassLoader().getResourceAsStream("$name.class")?.use { it.readBytes() }
                ?: javaClass.classLoader.getResourceAsStream("$name.class")?.use { it.readBytes() }
                ?: return@getOrPut null
            val reader = ClassReader(bytes)
            Type(reader.superName, reader.access and Opcodes.ACC_INTERFACE != 0)
        }
    }

    private const val OBJECT = "java/lang/Object"
}
