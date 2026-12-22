import java.io.BufferedOutputStream;
import java.io.BufferedReader;
import java.io.BufferedWriter;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Properties;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import tlc2.TLC;
import tlc2.TLCGlobals;
import tlc2.output.EC;
import tlc2.output.MP;
import tlc2.tool.TLCState;
import tlc2.util.IdThread;
import tlc2.value.impl.ModelValue;
import util.SimpleFilenameToStream;
import util.ToolIO;
import util.UniqueString;

public final class TraceBatchRunner {
    private static final int TIMEOUT_EXIT_CODE = 124;
    private static final int WORKER_STARTUP_TIMEOUT_SECONDS = 30;
    private static final String READY_PREFIX = "READY\t";
    private static final List<String> JVM_WARNINGS_TO_STDERR =
            List.of("-Xlog:disable", "-Xlog:all=warning:stderr");
    private static final String DONE_PREFIX = "DONE\t";
    private static final Properties STARTUP_PROPERTIES = (Properties) System.getProperties().clone();

    private TraceBatchRunner() {}

    public static void main(String[] args) throws Exception {
        if (args.length > 0 && "--worker".equals(args[0])) {
            runWorkerMain(args);
            return;
        }
        runCoordinatorMain(args);
    }

    private static void runCoordinatorMain(String[] args) throws Exception {
        Path manifestPath = null;
        int requestedWorkers = 4;
        long timeoutSeconds = 120;
        Path libDir = null;
        Path jarPath = null;
        Path classesDir = null;
        Path workerTmpRoot = null;
        List<String> workerJvmOpts = new ArrayList<>();

        for (int i = 0; i < args.length; i++) {
            String flag = args[i];
            if (i + 1 >= args.length) {
                throw new IllegalArgumentException("missing value for " + flag);
            }
            String value = args[++i];
            switch (flag) {
                case "--manifest":
                    manifestPath = Path.of(value);
                    break;
                case "--workers":
                    requestedWorkers = Integer.parseInt(value);
                    break;
                case "--timeout":
                    timeoutSeconds = Long.parseLong(value);
                    break;
                case "--lib":
                    libDir = Path.of(value);
                    break;
                case "--jar":
                    jarPath = Path.of(value);
                    break;
                case "--classes":
                    classesDir = Path.of(value);
                    break;
                case "--worker-tmp-root":
                    workerTmpRoot = Path.of(value);
                    break;
                case "--worker-jvm-opt":
                    workerJvmOpts.add(value);
                    break;
                default:
                    throw new IllegalArgumentException("unknown argument: " + flag);
            }
        }

        if (manifestPath == null || libDir == null || jarPath == null
                || classesDir == null || workerTmpRoot == null) {
            throw new IllegalArgumentException(
                    "required flags: --manifest --lib --jar --classes --worker-tmp-root");
        }
        if (requestedWorkers < 1) {
            throw new IllegalArgumentException("--workers must be >= 1");
        }
        if (timeoutSeconds < 1) {
            throw new IllegalArgumentException("--timeout must be >= 1");
        }

        List<Job> jobs = readManifest(manifestPath);
        if (jobs.isEmpty()) {
            return;
        }

        Files.createDirectories(workerTmpRoot);
        int workerCount = Math.min(requestedWorkers, jobs.size());
        ConcurrentLinkedQueue<Job> queue = new ConcurrentLinkedQueue<>(jobs);
        Set<Process> activeProcesses = ConcurrentHashMap.newKeySet();
        AtomicBoolean shuttingDown = new AtomicBoolean(false);

        Thread shutdownHook = new Thread(
                () -> terminateAll(activeProcesses, shuttingDown), "trace-batch-shutdown");
        Runtime.getRuntime().addShutdownHook(shutdownHook);

        ExecutorService readerExecutor = Executors.newCachedThreadPool(r -> {
            Thread t = new Thread(r, "worker-stdout-reader");
            t.setDaemon(true);
            return t;
        });

        AtomicInteger harnessErrors = new AtomicInteger(0);
        AtomicInteger workerSequence = new AtomicInteger(0);
        String javaBin = Path.of(System.getProperty("java.home"), "bin", "java").toString();
        String classpath = classesDir.toAbsolutePath() + File.pathSeparator + jarPath.toAbsolutePath();

        WorkerConfig config = new WorkerConfig(
                javaBin,
                classpath,
                libDir.toAbsolutePath(),
                workerTmpRoot.toAbsolutePath(),
                workerJvmOpts,
                timeoutSeconds);

        List<Thread> coordinatorThreads = new ArrayList<>(workerCount);
        for (int i = 0; i < workerCount; i++) {
            int slotId = i;
            Thread t = new Thread(() -> {
                try {
                    runCoordinatorSlot(
                            slotId,
                            queue,
                            config,
                            activeProcesses,
                            shuttingDown,
                            readerExecutor,
                            workerSequence);
                } catch (Throwable error) {
                    if (!shuttingDown.get()) {
                        harnessErrors.incrementAndGet();
                        error.printStackTrace(System.err);
                    }
                }
            }, "trace-slot-" + slotId);
            t.start();
            coordinatorThreads.add(t);
        }

        try {
            for (Thread t : coordinatorThreads) {
                t.join();
            }
        } finally {
            terminateAll(activeProcesses, shuttingDown);
            readerExecutor.shutdownNow();
            try {
                Runtime.getRuntime().removeShutdownHook(shutdownHook);
            } catch (IllegalStateException ignored) {
            }
        }

        if (harnessErrors.get() > 0) {
            System.exit(2);
        }
    }

    private static void terminateAll(Set<Process> activeProcesses, AtomicBoolean shuttingDown) {
        shuttingDown.set(true);
        for (Process proc : activeProcesses) {
            destroyProcessTree(proc);
        }
        activeProcesses.clear();
    }

    private static void destroyProcessTree(Process proc) {
        if (proc == null) {
            return;
        }
        try {
            proc.toHandle().descendants().forEach(ProcessHandle::destroyForcibly);
        } catch (Throwable ignored) {
        }
        try {
            proc.destroyForcibly();
        } catch (Throwable ignored) {
        }
        try {
            proc.waitFor(5, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private static List<Job> readManifest(Path manifestPath) throws IOException {
        List<String> lines = Files.readAllLines(manifestPath, StandardCharsets.UTF_8);
        List<Job> jobs = new ArrayList<>(lines.size());
        for (String line : lines) {
            if (line.isEmpty()) {
                continue;
            }
            String[] fields = line.split("\t", -1);
            if (fields.length < 8) {
                throw new IllegalArgumentException(
                        "invalid manifest line (expected >= 8 columns): " + line);
            }
            String jsonProp = fields.length >= 9 ? fields[8] : "";
            jobs.add(new Job(
                    fields[0],
                    fields[1],
                    fields[2],
                    fields[3],
                    fields[4],
                    fields[5],
                    fields[6],
                    fields[7],
                    jsonProp));
        }
        return jobs;
    }

    private static void runCoordinatorSlot(
            int slotId,
            ConcurrentLinkedQueue<Job> queue,
            WorkerConfig config,
            Set<Process> activeProcesses,
            AtomicBoolean shuttingDown,
            ExecutorService readerExecutor,
            AtomicInteger workerSequence) throws IOException {
        WorkerHandle worker = null;
        try {
            Job job;
            while (!shuttingDown.get() && (job = queue.poll()) != null) {
                if (worker == null || !worker.process.isAlive()) {
                    closeWorker(worker, activeProcesses);
                    worker = startWorker(
                            slotId,
                            workerSequence.incrementAndGet(),
                            config,
                            activeProcesses,
                            shuttingDown,
                            readerExecutor);
                }

                String request = String.join(
                        "\t",
                        "RUN",
                        job.id,
                        job.specDir,
                        job.specFile,
                        job.cfgFile,
                        job.generatedDir,
                        job.metaDir,
                        job.logFile,
                        job.jsonProp);

                try {
                    worker.stdin.write(request);
                    worker.stdin.newLine();
                    worker.stdin.flush();
                } catch (IOException writeError) {
                    closeWorker(worker, activeProcesses);
                    worker = startWorker(
                            slotId,
                            workerSequence.incrementAndGet(),
                            config,
                            activeProcesses,
                            shuttingDown,
                            readerExecutor);
                    worker.stdin.write(request);
                    worker.stdin.newLine();
                    worker.stdin.flush();
                }

                WorkerHandle activeWorker = worker;
                Future<String> replyFuture = readerExecutor.submit(activeWorker.stdout::readLine);
                String reply;
                try {
                    reply = replyFuture.get(config.timeoutSeconds, TimeUnit.SECONDS);
                } catch (TimeoutException timeout) {
                    replyFuture.cancel(true);
                    long timedOutPid = activeWorker.pid;
                    closeWorker(activeWorker, activeProcesses);
                    worker = null;
                    writeResult(job.resultFile, TIMEOUT_EXIT_CODE, timedOutPid);
                    continue;
                } catch (InterruptedException interrupted) {
                    Thread.currentThread().interrupt();
                    closeWorker(activeWorker, activeProcesses);
                    worker = null;
                    return;
                } catch (ExecutionException execError) {
                    reply = null;
                }

                if (reply == null || !reply.startsWith(DONE_PREFIX)) {
                    long crashedPid = activeWorker.pid;
                    int exitCode = reapCrashedWorker(activeWorker, activeProcesses);
                    worker = null;
                    appendCrashNote(job.logFile, activeWorker.stderrLog, exitCode, reply);
                    writeResult(job.resultFile, exitCode == 0 ? 1 : exitCode, crashedPid);
                    continue;
                }

                String[] parts = reply.split("\t", -1);
                if (parts.length < 3 || !job.id.equals(parts[1])) {
                    long badPid = activeWorker.pid;
                    closeWorker(activeWorker, activeProcesses);
                    worker = null;
                    appendCrashNote(job.logFile, activeWorker.stderrLog, 1, reply);
                    writeResult(job.resultFile, 1, badPid);
                    continue;
                }
                int exitCode = Integer.parseInt(parts[2]);
                writeResult(job.resultFile, exitCode, activeWorker.pid);
            }
        } finally {
            shutdownWorkerGracefully(worker, activeProcesses);
        }
    }

    private static WorkerHandle startWorker(
            int slotId,
            int instanceId,
            WorkerConfig config,
            Set<Process> activeProcesses,
            AtomicBoolean shuttingDown,
            ExecutorService readerExecutor) throws IOException {
        if (shuttingDown.get()) {
            throw new IOException("shutting down");
        }
        Path workerDir = config.workerTmpRoot.resolve("slot-" + slotId + "-" + instanceId);
        Path tmpDir = workerDir.resolve("tmp");
        Path workDir = workerDir.resolve("work");
        Path stderrLog = workerDir.resolve("worker.stderr.log");
        Files.createDirectories(tmpDir);
        Files.createDirectories(workDir);

        List<String> cmd = new ArrayList<>();
        cmd.add(config.javaBin);
        cmd.addAll(JVM_WARNINGS_TO_STDERR);
        cmd.add("-XX:+UseParallelGC");
        cmd.addAll(config.workerJvmOpts);
        cmd.add("-Djava.io.tmpdir=" + tmpDir);
        cmd.add("-cp");
        cmd.add(config.classpath);
        cmd.add("TraceBatchRunner");
        cmd.add("--worker");
        cmd.add("--lib");
        cmd.add(config.libDir.toString());

        ProcessBuilder pb = new ProcessBuilder(cmd);
        pb.directory(workDir.toFile());
        pb.redirectError(stderrLog.toFile());
        Process proc = pb.start();
        activeProcesses.add(proc);
        if (shuttingDown.get()) {
            destroyProcessTree(proc);
            activeProcesses.remove(proc);
            throw new IOException("shutting down");
        }

        BufferedWriter stdin = new BufferedWriter(
                new OutputStreamWriter(proc.getOutputStream(), StandardCharsets.UTF_8));
        BufferedReader stdout = new BufferedReader(
                new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8));

        Future<String> readyFuture = readerExecutor.submit(stdout::readLine);
        String readyLine;
        try {
            readyLine = readyFuture.get(WORKER_STARTUP_TIMEOUT_SECONDS, TimeUnit.SECONDS);
        } catch (TimeoutException | ExecutionException e) {
            readyFuture.cancel(true);
            closeWorker(new WorkerHandle(proc, stdin, stdout, stderrLog, proc.pid()), activeProcesses);
            throw new IOException("worker JVM failed to start: " + readSnippet(stderrLog), e);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            closeWorker(new WorkerHandle(proc, stdin, stdout, stderrLog, proc.pid()), activeProcesses);
            throw new IOException("interrupted waiting for worker JVM startup", e);
        }

        if (readyLine == null || !readyLine.startsWith(READY_PREFIX)) {
            closeWorker(new WorkerHandle(proc, stdin, stdout, stderrLog, proc.pid()), activeProcesses);
            throw new IOException(
                    "unexpected worker handshake '" + readyLine + "': " + readSnippet(stderrLog));
        }
        long workerPid = Long.parseLong(readyLine.substring(READY_PREFIX.length()).trim());
        return new WorkerHandle(proc, stdin, stdout, stderrLog, workerPid);
    }

    private static void shutdownWorkerGracefully(WorkerHandle worker, Set<Process> activeProcesses) {
        if (worker == null) {
            return;
        }
        try {
            worker.stdin.write("QUIT");
            worker.stdin.newLine();
            worker.stdin.flush();
            worker.stdin.close();
            if (!worker.process.waitFor(5, TimeUnit.SECONDS)) {
                destroyProcessTree(worker.process);
            }
        } catch (IOException e) {
            destroyProcessTree(worker.process);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            destroyProcessTree(worker.process);
        } finally {
            activeProcesses.remove(worker.process);
            closeQuietly(worker.stdout);
        }
    }

    private static void closeWorker(WorkerHandle worker, Set<Process> activeProcesses) {
        if (worker == null) {
            return;
        }
        try {
            closeQuietly(worker.stdin);
            closeQuietly(worker.stdout);
            destroyProcessTree(worker.process);
        } finally {
            activeProcesses.remove(worker.process);
        }
    }

    private static int reapCrashedWorker(WorkerHandle worker, Set<Process> activeProcesses) {
        int code = 1;
        try {
            closeQuietly(worker.stdin);
            closeQuietly(worker.stdout);
            if (worker.process.waitFor(5, TimeUnit.SECONDS)) {
                code = worker.process.exitValue();
            } else {
                destroyProcessTree(worker.process);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            destroyProcessTree(worker.process);
        } finally {
            activeProcesses.remove(worker.process);
        }
        return code;
    }

    private static void appendCrashNote(String logFile, Path stderrLog, int exitCode, String reply)
            throws IOException {
        Path logPath = Path.of(logFile);
        Path parent = logPath.getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }
        StringBuilder sb = new StringBuilder();
        sb.append("TraceBatchRunner worker terminated unexpectedly (exit=")
                .append(exitCode)
                .append(", reply=")
                .append(reply)
                .append(")\n");
        String stderrSnippet = readSnippet(stderrLog);
        if (!stderrSnippet.isEmpty()) {
            sb.append(stderrSnippet).append('\n');
        }
        try (FileOutputStream fos = new FileOutputStream(logPath.toFile(), true)) {
            fos.write(sb.toString().getBytes(StandardCharsets.UTF_8));
        }
    }

    private static String readSnippet(Path file) {
        try {
            if (!Files.isRegularFile(file)) {
                return "";
            }
            String text = Files.readString(file, StandardCharsets.UTF_8).trim();
            return text.length() > 2000 ? text.substring(text.length() - 2000) : text;
        } catch (IOException e) {
            return "";
        }
    }

    private static void writeResult(String resultFile, int exitCode, long workerPid) throws IOException {
        Path path = Path.of(resultFile);
        Path parent = path.getParent();
        if (parent != null) {
            Files.createDirectories(parent);
        }
        Files.writeString(path, exitCode + "\t" + workerPid + "\n", StandardCharsets.UTF_8);
    }

    private static void closeQuietly(AutoCloseable closeable) {
        if (closeable == null) {
            return;
        }
        try {
            closeable.close();
        } catch (Exception ignored) {
        }
    }

    private static void runWorkerMain(String[] args) throws Exception {
        String libDir = null;
        for (int i = 1; i < args.length; i++) {
            if ("--lib".equals(args[i]) && i + 1 < args.length) {
                libDir = args[++i];
            } else {
                throw new IllegalArgumentException("unknown worker argument: " + args[i]);
            }
        }
        if (libDir == null) {
            throw new IllegalArgumentException("worker requires --lib");
        }

        PrintStream protoOut = System.out;
        PrintStream protoErr = System.err;
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));

        long pid = ProcessHandle.current().pid();
        protoOut.println(READY_PREFIX + pid);
        protoOut.flush();

        String line;
        while ((line = in.readLine()) != null) {
            if ("QUIT".equals(line)) {
                break;
            }
            if (!line.startsWith("RUN\t")) {
                protoErr.println("unexpected worker command: " + line);
                protoErr.flush();
                System.exit(2);
            }
            String[] fields = line.split("\t", -1);
            if (fields.length < 8) {
                protoErr.println("malformed RUN command: " + line);
                protoErr.flush();
                System.exit(2);
            }
            String jobId = fields[1];
            String specDir = fields[2];
            String specFile = fields[3];
            String cfgFile = fields[4];
            String generatedDir = fields[5];
            String metaDir = fields[6];
            String logFile = fields[7];
            String jsonProp = fields.length >= 9 ? fields[8] : "";

            int exitCode = executeSingleJob(
                    specDir,
                    specFile,
                    cfgFile,
                    generatedDir,
                    metaDir,
                    logFile,
                    libDir,
                    jsonProp,
                    protoOut,
                    protoErr);

            protoOut.println(DONE_PREFIX + jobId + "\t" + exitCode);
            protoOut.flush();
        }
        System.exit(0);
    }

    private static int executeSingleJob(
            String specDir,
            String specFile,
            String cfgFile,
            String generatedDir,
            String metaDir,
            String logFile,
            String libDir,
            String jsonProp,
            PrintStream protoOut,
            PrintStream protoErr) {
        Path logPath = Path.of(logFile);
        Path logParent = logPath.getParent();
        if (logParent != null) {
            try {
                Files.createDirectories(logParent);
            } catch (IOException e) {
                protoErr.println("cannot create log dir " + logParent + ": " + e);
                return 1;
            }
        }

        PrintStream logStream;
        try {
            logStream = new PrintStream(
                    new BufferedOutputStream(new FileOutputStream(logPath.toFile()), 8192),
                    false,
                    StandardCharsets.UTF_8);
        } catch (IOException e) {
            protoErr.println("cannot open log file " + logFile + ": " + e);
            return 1;
        }

        int exitCode = 1;
        try {
            resetTlcStaticState(specDir, jsonProp);
            String[] libPaths = generatedDir.isEmpty()
                    ? new String[] {libDir}
                    : new String[] {generatedDir, libDir};
            SimpleFilenameToStream resolver = new SimpleFilenameToStream(libPaths);
            ToolIO.setDefaultResolver(resolver);

            System.setOut(logStream);
            System.setErr(logStream);
            ToolIO.out = logStream;
            ToolIO.err = logStream;

            String absSpec = new File(specDir, specFile).getAbsolutePath();
            String[] tlcArgs = new String[] {
                "-workers", "1",
                "-cleanup",
                "-noGenerateSpecTE",
                "-metadir", metaDir,
                "-config", cfgFile,
                absSpec
            };

            TLC tlc = new TLC();
            if (!tlc.handleParameters(tlcArgs)) {
                exitCode = 1;
            } else {
                tlc.setResolver(resolver);
                int errorConstant = tlc.process();
                exitCode = EC.ExitStatus.errorConstantToExitStatus(errorConstant);
            }
        } catch (Throwable error) {
            error.printStackTrace(logStream);
            exitCode = 1;
        } finally {
            try {
                MP.flush();
            } catch (Throwable ignored) {
            }
            logStream.flush();
            logStream.close();

            System.setOut(protoOut);
            System.setErr(protoErr);
            ToolIO.out = protoOut;
            ToolIO.err = protoErr;
            releaseTlcReferences();
        }
        return exitCode;
    }

    private static void resetTlcStaticState(String specDir, String jsonProp) {
        restoreSystemProperties();
        if (jsonProp != null && !jsonProp.isEmpty()) {
            System.setProperty("JSON", jsonProp);
        }

        // Reset variable/defn slot indices without reinitializing internTbl, which
        // would invalidate BuiltInOPs.OpCodeTable token indices.
        UniqueString.setVariableCount(0);
        for (UniqueString us : UniqueString.internTbl.toMap().values()) {
            us.setLoc(-1);
        }

        TLCGlobals.enumBound = 2000;
        TLCGlobals.setBound = 1000000;
        TLCGlobals.setNumWorkers(1);
        TLCGlobals.livenessThreshold = 0.1d;
        TLCGlobals.livenessGraphSizeThreshold = 0.1d;
        TLCGlobals.livenessRatio = 0.2d;
        TLCGlobals.lnCheck = "default";
        TLCGlobals.mainChecker = null;
        TLCGlobals.simulator = null;
        TLCGlobals.coverageInterval = -1;
        TLCGlobals.DFIDMax = -1;
        TLCGlobals.continuation = false;
        TLCGlobals.printDiffsOnly = false;
        TLCGlobals.warn = true;
        TLCGlobals.metaDir = null;
        TLCGlobals.useView = false;
        TLCGlobals.useGZIP = false;
        TLCGlobals.debug = false;
        TLCGlobals.tool = false;
        TLCGlobals.expand = true;

        ModelValue.init();
        TLCState.Empty = null;
        IdThread.resetCurrentState();

        ToolIO.reset();
        ToolIO.setMode(ToolIO.SYSTEM);
        String dirWithSep = specDir.endsWith(File.separator) ? specDir : specDir + File.separator;
        ToolIO.setUserDir(dirWithSep);
    }

    private static void restoreSystemProperties() {
        System.setProperties((Properties) STARTUP_PROPERTIES.clone());
    }

    private static void releaseTlcReferences() {
        restoreSystemProperties();
        TLCGlobals.mainChecker = null;
        TLCGlobals.simulator = null;
        TLCGlobals.metaDir = null;
        ModelValue.init();
        TLCState.Empty = null;
        IdThread.resetCurrentState();
        ToolIO.reset();
    }

    private static final class Job {
        final String id;
        final String specDir;
        final String specFile;
        final String cfgFile;
        final String generatedDir;
        final String metaDir;
        final String logFile;
        final String resultFile;
        final String jsonProp;

        Job(
                String id,
                String specDir,
                String specFile,
                String cfgFile,
                String generatedDir,
                String metaDir,
                String logFile,
                String resultFile,
                String jsonProp) {
            this.id = id;
            this.specDir = specDir;
            this.specFile = specFile;
            this.cfgFile = cfgFile;
            this.generatedDir = generatedDir;
            this.metaDir = metaDir;
            this.logFile = logFile;
            this.resultFile = resultFile;
            this.jsonProp = jsonProp;
        }
    }

    private static final class WorkerConfig {
        final String javaBin;
        final String classpath;
        final Path libDir;
        final Path workerTmpRoot;
        final List<String> workerJvmOpts;
        final long timeoutSeconds;

        WorkerConfig(
                String javaBin,
                String classpath,
                Path libDir,
                Path workerTmpRoot,
                List<String> workerJvmOpts,
                long timeoutSeconds) {
            this.javaBin = javaBin;
            this.classpath = classpath;
            this.libDir = libDir;
            this.workerTmpRoot = workerTmpRoot;
            this.workerJvmOpts = workerJvmOpts;
            this.timeoutSeconds = timeoutSeconds;
        }
    }

    private static final class WorkerHandle {
        final Process process;
        final BufferedWriter stdin;
        final BufferedReader stdout;
        final Path stderrLog;
        final long pid;

        WorkerHandle(
                Process process,
                BufferedWriter stdin,
                BufferedReader stdout,
                Path stderrLog,
                long pid) {
            this.process = process;
            this.stdin = stdin;
            this.stdout = stdout;
            this.stderrLog = stderrLog;
            this.pid = pid;
        }
    }
}
