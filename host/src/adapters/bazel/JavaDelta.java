// Incremental javac for ordinary libraries. JDK 25 provides a class-file API
// so ABI checks do not depend on textual javap output or constant-pool indexes.
import java.io.*;
import java.lang.classfile.*;
import java.net.*;
import java.nio.channels.*;
import java.nio.file.*;
import java.util.*;
import java.util.jar.JarFile;
import java.util.regex.*;
import javax.tools.*;
import static java.nio.charset.StandardCharsets.UTF_8;

public class JavaDelta {
    private static final JavaCompiler COMPILER = ToolProvider.getSystemJavaCompiler();
    private static final ClassFile FORMAT = ClassFile.of(ClassFile.ConstantPoolSharingOption.NEW_POOL);
    private static final ClassTransform HEADER = ClassTransform.transformingMethods(
            MethodTransform.dropping(e -> e instanceof CodeModel));

    private static byte[] header(byte[] bytes) {
        return FORMAT.transformClass(FORMAT.parse(bytes), HEADER);
    }

    // Exclude the previous definitions of every selected source. Otherwise javac
    // could resolve a removed inner class or member against its stale bytecode.
    private static final class Filter extends ForwardingJavaFileManager<StandardJavaFileManager> {
        final Set<String> hidden;
        Filter(StandardJavaFileManager delegate, Set<String> hidden) {
            super(delegate);
            this.hidden = hidden;
        }
        @Override public Iterable<JavaFileObject> list(Location loc, String pkg,
                Set<JavaFileObject.Kind> kinds, boolean recurse) throws IOException {
            var entries = super.list(loc, pkg, kinds, recurse);
            if (loc != StandardLocation.CLASS_PATH) return entries;
            var files = new ArrayList<JavaFileObject>();
            for (var f : entries) {
                if (!hidden.contains(inferBinaryName(loc, f))) files.add(f);
            }
            return files;
        }
        @Override public JavaFileObject getJavaFileForInput(Location loc, String name,
                JavaFileObject.Kind kind) throws IOException {
            if (loc == StandardLocation.CLASS_PATH && hidden.contains(name)) return null;
            return super.getJavaFileForInput(loc, name, kind);
        }
    }

    private static String compile(Path request) throws IOException {
        var lines = Files.readAllLines(request);
        var out = Path.of(lines.get(0));
        var thin = Path.of(lines.get(1));
        var sources = lines.subList(3, lines.size()).stream().map(Path::of).toList();
        var packages = new HashMap<String, Set<String>>();
        for (var p : sources) {
            // An ambiguous package or an unusual source layout goes through full javac.
            var m = Pattern.compile("(?m)^\\s*package\\s+([\\w.]+)\\s*;").matcher(Files.readString(p));
            var pkg = m.find() ? m.group(1).replace('.', '/') + "/" : "";
            if (!p.toString().endsWith("/" + pkg + p.getFileName())) return "batch";
            packages.computeIfAbsent(pkg, k -> new HashSet<>()).add(p.getFileName().toString());
        }
        var previous = new HashMap<String, byte[]>();
        var hidden = new HashSet<String>();
        var seen = new HashSet<String>();
        try (var jar = new JarFile(thin.toFile())) {
            for (var entry : Collections.list(jar.entries())) {
                String name = entry.getName();
                if (!name.endsWith(".class")) continue;
                String prefix = name.substring(0, name.lastIndexOf('/') + 1);
                var wanted = packages.get(prefix);
                if (wanted == null) continue;
                byte[] bytes;
                try (var in = jar.getInputStream(entry)) { bytes = in.readAllBytes(); }
                var source = FORMAT.parse(bytes).findAttribute(Attributes.sourceFile());
                if (source.isEmpty()) return "batch";
                var file = source.get().sourceFile().stringValue();
                if (!wanted.contains(file)) continue;
                seen.add(prefix + file);
                previous.put(name, bytes);
                hidden.add(name.substring(0, name.length() - 6).replace('/', '.'));
            }
        }
        if (seen.size() != sources.size()) return "batch";
        var options = List.of("-d", out.toString(), "-encoding", "UTF-8", "-nowarn", "-proc:none",
            "-implicit:none", "-sourcepath", "", "-classpath", thin + File.pathSeparator + lines.get(2),
            "--add-exports=java.base/jdk.internal.misc=ALL-UNNAMED",
            "--add-exports=java.base/jdk.internal.vm=ALL-UNNAMED");
        try (var standard = COMPILER.getStandardFileManager(null, Locale.ROOT, UTF_8)) {
            var task = COMPILER.getTask(null, new Filter(standard, hidden), null, options, null,
                                       standard.getJavaFileObjectsFromPaths(sources));
            if (!task.call()) return "batch";
        }
        boolean same = true;
        try (var stream = Files.walk(out)) {
            for (var file : stream.filter(Files::isRegularFile).toList()) {
                var old = previous.remove(out.relativize(file).toString());
                if (old == null) return "abi";
                var bytes = Files.readAllBytes(file);
                if (!Arrays.equals(old, bytes)) {
                    if (!Arrays.equals(header(old), header(bytes))) return "abi";
                    same = false;
                }
            }
        }
        return !previous.isEmpty() ? "abi" : same ? "same" : "patch";
    }

    private static String invoke(String request) {
        try {
            return compile(Path.of(request));
        } catch (Exception ex) {
            System.err.println("incremental javac: " + ex);
            return "batch";
        }
    }

    public static void main(String[] args) throws IOException {
        if (!args[0].equals("--serve")) {
            System.out.println(invoke(args[0]));
            return;
        }
        // The build lock serializes clients. The socket lives in a private cache.
        try (var server = ServerSocketChannel.open(StandardProtocolFamily.UNIX);
             var selector = Selector.open()) {
            server.bind(UnixDomainSocketAddress.of("javac.sock"));
            server.configureBlocking(false);
            server.register(selector, SelectionKey.OP_ACCEPT);
            while (selector.select(120000) > 0) {
                selector.selectedKeys().clear();
                try (var client = server.accept()) {
                    if (client == null) continue;
                    var line = new BufferedReader(Channels.newReader(client, UTF_8)).readLine();
                    if (line == null) continue;
                    if (line.equals("stop")) return;
                    var writer = Channels.newWriter(client, UTF_8);
                    writer.write(invoke(line) + "\n");
                    writer.flush();
                }
            }
        }
    }
}
