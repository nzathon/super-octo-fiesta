package com.azalea.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONObject
import java.io.BufferedWriter
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

data class PlayerRow(val id: String, val name: String, val display: String, val ping: Int?, val self: Boolean, val hash: String? = null)

data class ChatQuickCmd(val cmd: String, val run: Boolean = false)

data class ChatLine(val id: Long, val text: String, val cmds: List<ChatQuickCmd> = emptyList(), val timeMs: Long = System.currentTimeMillis())

data class TabSuggestion(val text: String, val tip: String? = null)

data class TabCompletionState(
    val id: Int = 0,
    val start: Int = 0,
    val end: Int = 0,
    val items: List<TabSuggestion> = emptyList(),
)

fun copyText(ctx: Context, label: String, text: String) {
    val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cm.setPrimaryClip(ClipData.newPlainText(label, text))
}

/**
 * Pengendali inti Azalea. Menjalankan libazalea.so sebagai proses anak (satu koneksi = satu proses)
 * dan berbicara lewat pipa stdin/stdout. Sambung ulang otomatis diatur di sini.
 */
object Core {
    val info = MutableStateFlow("Inti: Azalea (Rust)")
    val infoBad = MutableStateFlow(false)
    val status = MutableStateFlow("offline")        // offline | connecting | online | reconnecting
    val onlineSinceMs = MutableStateFlow<Long?>(null)
    val logs = MutableStateFlow<List<String>>(emptyList())
    val chat = MutableStateFlow<List<ChatLine>>(emptyList())        // baris chat (berkode ANSI + click command)
    val players = MutableStateFlow<List<PlayerRow>>(emptyList())
    val completions = MutableStateFlow(TabCompletionState())
    /** Data WebView dikelola secara global lewat WebTabBus (snapshot terbaru per channel). */

    /** Azalea hanya mengerti satu versi Minecraft (yang ada di dalamnya); dropdown ini cuma tampilan. */
    val versions = MutableStateFlow(listOf("1.21.11", "1.21.8", "1.21.5", "1.21.4", "1.21.1", "1.20.6", "1.20.4", "1.19.4", "1.18.2", "1.16.5", "1.12.2", "1.8.8"))

    private lateinit var app: Context
    private val timeFmt = SimpleDateFormat("HH:mm:ss", Locale.getDefault())
    private val sched = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "core-sched").apply { isDaemon = true } }
    private val ansi = Regex("\u001B\\[[0-9;]*[A-Za-z]")

    private var wanted: Pair<Server, Account>? = null   // tidak null = pengguna ingin tersambung
    private var proc: Process? = null
    private var writer: BufferedWriter? = null
    private var gen = 0
    private var attempt = 0
    private val chatSeq = AtomicLong(0L)
    private var completeSeq = 1
    @Volatile
    private var expectedCompleteId = 0

    /** Koneksi yang sedang diinginkan (server, akun), atau null kalau tidak ada. Dipakai UI untuk membuka layar sesi. */
    @Synchronized
    fun current(): Pair<Server, Account>? = wanted

    fun init(ctx: Context) {
        if (!::app.isInitialized) {
            app = ctx.applicationContext
            CorePack.refreshInfo(app)
            ModStorage.load()
            Modules.load(app)
        }
    }

    fun appLog(text: String) = addLog(text)
    fun clearLogs() { synchronized(logs) { logs.value = emptyList() } }
    fun clearChat() { synchronized(chat) { chat.value = emptyList() } }

    private fun addLog(text: String) {
        val stamp = synchronized(timeFmt) { timeFmt.format(Date()) }
        synchronized(logs) { logs.value = (logs.value + "$stamp $text").takeLast(400) }
    }

    @Synchronized
    fun connect(sv: Server, acc: Account) {
        wanted = sv to acc
        onlineSinceMs.value = null
        attempt = 0
        BotService.start(app)
        launch(++gen)
    }

    @Synchronized
    fun disconnect() {
        wanted = null
        gen++
        killProc()
        status.value = "offline"
        onlineSinceMs.value = null
        players.value = emptyList()
        completions.value = TabCompletionState()
        WebTabBus.clear()
        addLog("diputus oleh pengguna")
        BotService.stop(app)
    }

    /** Hentikan proses inti dan tunggu hingga benar-benar berhenti sebelum binary ditimpa. */
    fun stopAndAwait(timeoutMs: Long = 1500L) {
        val oldProc: Process?
        synchronized(this) {
            wanted = null
            gen++
            oldProc = proc
            try { writer?.close() } catch (_: Throwable) { }
            try { oldProc?.destroy() } catch (_: Throwable) { }
            proc = null
            writer = null
            status.value = "offline"
            onlineSinceMs.value = null
            players.value = emptyList()
            completions.value = TabCompletionState()
            WebTabBus.clear()
            BotService.stop(app)
        }
        if (oldProc != null) {
            try {
                if (!oldProc.waitFor(timeoutMs, TimeUnit.MILLISECONDS)) {
                    oldProc.destroyForcibly()
                    oldProc.waitFor(500, TimeUnit.MILLISECONDS)
                }
            } catch (_: Throwable) { }
        }
    }

    private fun addChat(text: String, cmds: List<ChatQuickCmd>) {
        val line = ChatLine(chatSeq.incrementAndGet(), text, cmds)
        synchronized(chat) { chat.value = (chat.value + line).takeLast(500) }
    }

    /** Kirim storage hasil edit pengguna ke inti yang sedang berjalan (kalau ada). */
    @Synchronized
    fun sendStorage(m: String, obj: JSONObject) {
        try {
            writer?.apply {
                write(JSONObject().put("t", "storage").put("m", m).put("v", obj).toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    @Synchronized
    fun send(text: String) {
        val t = text.trim()
        if (t.isEmpty()) return
        try {
            writer?.apply { write(JSONObject().put("t", "chat").put("v", t).toString()); newLine(); flush() }
        } catch (_: Throwable) { }
    }

    @Synchronized
    fun requestComplete(text: String, force: Boolean = false) {
        if (text.isEmpty() || (!text.startsWith("/") && !force)) {
            expectedCompleteId++
            completions.value = TabCompletionState()
            return
        }
        val id = ++completeSeq
        expectedCompleteId = id
        try {
            writer?.apply {
                write(
                    JSONObject()
                        .put("t", "complete")
                        .put("id", id)
                        .put("v", text)
                        .put("force", force)
                        .toString()
                )
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    fun clearCompletions() {
        expectedCompleteId++
        completions.value = TabCompletionState()
    }

    /** Aksi inventory: left | right | shift | select | use | close | detail. */
    @Synchronized
    fun sendInv(action: String, slot: Int = 0) {
        try {
            writer?.apply {
                write(JSONObject().put("t", "inv").put("a", action).put("slot", slot).toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    @Synchronized
    fun sendInvLook(yaw: Double?, pitch: Double) {
        try {
            val o = JSONObject().put("t", "inv").put("a", "look").put("pitch", pitch)
            if (yaw != null) o.put("yaw", yaw)
            writer?.apply {
                write(o.toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    @Synchronized
    fun sendInvLookStep(dyaw: Double, dpitch: Double) {
        try {
            val o = JSONObject().put("t", "inv").put("a", "look_step").put("dyaw", dyaw).put("dpitch", dpitch)
            writer?.apply {
                write(o.toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    /** Kirim aksi dari tab WebView dinamis ke inti Azalea. */
    @Synchronized
    fun sendWeb(channel: String, action: String, payloadJson: String = "{}") {
        try {
            val payload: Any = try {
                org.json.JSONTokener(payloadJson.ifBlank { "{}" }).nextValue() ?: JSONObject()
            } catch (_: Throwable) {
                payloadJson
            }
            writer?.apply {
                write(JSONObject().put("t", "web").put("ch", channel).put("a", action).put("v", payload).toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    /** Kirim perubahan setelan modul ke inti yang sedang berjalan (kalau ada). */
    @Synchronized
    fun sendSetting(id: String, key: String, value: Any) {
        try {
            writer?.apply {
                write(JSONObject().put("t", "set").put("m", id).put("k", key).put("v", value).toString())
                newLine(); flush()
            }
        } catch (_: Throwable) { }
    }

    private fun killProc() {
        try { writer?.close() } catch (_: Throwable) { }
        proc?.destroy()
        proc = null
        writer = null
    }

    // dipanggil dalam keadaan terkunci
    private fun launch(g: Int) {
        val target = wanted ?: return
        killProc()
        status.value = if (attempt == 0) "connecting" else "reconnecting"
        Thread({ runBot(g, target.first, target.second) }, "bot-$g").start()
    }

    private fun runBot(g: Int, sv: Server, acc: Account) {
        val bin = CorePack.resolveBinary(app)
        if (bin == null || !bin.exists()) {
            addLog("GAGAL: inti Azalea tidak ditemukan (coba import azalea-core-pack.zip)")
            infoBad.value = true
            info.value = "Inti Azalea tidak ditemukan"
            synchronized(this) { if (g == gen) { wanted = null; status.value = "offline" } }
            return
        }
        addLog("inti aktif: " + if (CorePack.isUsingExternal(app)) "eksternal (${bin.name})" else "bawaan APK")
        // DNS dikerjakan di sini (Android punya DNS sendiri). Azalea tidak boleh memakai resolver-nya,
        // karena resolver itu butuh konteks JNI yang tidak ada di proses terpisah.
        var rhost = sv.host
        var rport = sv.port
        if (sv.port == 25565) ServerPing.srv(sv.host)?.let { rhost = it.first; rport = it.second }
        val ip: String? = try {
            java.net.InetAddress.getAllByName(rhost).sortedBy { it is java.net.Inet6Address }.firstOrNull()?.hostAddress
        } catch (_: Throwable) { null }
        if (ip == null) {
            addLog("gagal mencari alamat IP untuk $rhost (cek internet)")
            synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
            return
        }
        if (rhost != sv.host || rport != sv.port) addLog("SRV: ${sv.host} -> $rhost:$rport")
        fun startBinary(targetBin: File): Process {
            targetBin.parentFile?.setExecutable(true, false)
            if (!targetBin.canExecute()) targetBin.setExecutable(true, false)
            val pb = ProcessBuilder(targetBin.absolutePath).redirectErrorStream(true)
            pb.environment()["RUST_LOG"] = "azalea=info,warn"
            pb.environment()["RUST_BACKTRACE"] = "full"
            CorePack.configureProcessEnv(app, targetBin, pb)
            return pb.start()
        }

        val p: Process = try {
            startBinary(bin)
        } catch (e: Throwable) {
            val errMsg = "${e.javaClass.simpleName}: ${e.message}"
            if (CorePack.isExternalBinary(app, bin)) {
                val bundled = CorePack.bundledBinary(app)
                if (bundled != null) {
                    addLog("gagal menjalankan inti eksternal ($errMsg), mencoba inti bawaan APK...")
                    CorePack.markExternalFailure(app, "Core eksternal gagal dijalankan ($errMsg)")
                    try {
                        startBinary(bundled)
                    } catch (e2: Throwable) {
                        addLog("gagal menjalankan inti bawaan: ${e2.javaClass.simpleName}: ${e2.message}")
                        synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
                        return
                    }
                } else {
                    addLog("gagal menjalankan inti: $errMsg")
                    CorePack.markExternalFailure(app, errMsg)
                    synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
                    return
                }
            } else {
                addLog("gagal menjalankan inti: $errMsg")
                synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
                return
            }
        }
        synchronized(this) {
            if (g != gen) { p.destroy(); return }
            proc = p
            writer = p.outputStream.bufferedWriter()
            val cfg = JSONObject().put("host", sv.host).put("port", sv.port)
                .put("username", acc.username).put("ip", ip).put("rport", rport)
                .put("modules", Store.modulesJson()).put("storage", ModStorage.all())
            try { writer?.apply { write(cfg.toString()); newLine(); flush() } } catch (_: Throwable) { }
        }
        addLog("menyambung ke ${sv.host}:${sv.port} sebagai ${acc.username}")
        try {
            p.inputStream.bufferedReader().forEachLine { handleLine(g, it) }
        } catch (_: Throwable) { }
        val code = try { p.waitFor() } catch (_: Throwable) { -1 }
        synchronized(this) {
            if (g != gen) return
            proc = null
            writer = null
            status.value = "offline"
            onlineSinceMs.value = null
            players.value = emptyList()
            completions.value = TabCompletionState()
            WebTabBus.clear()
            addLog("bot berhenti (kode $code)")
            scheduleReconnect(g)
        }
    }

    private fun handleLine(g: Int, raw: String) {
        val trimmed = raw.trimEnd()
        val line = if (trimmed.trimStart().startsWith("{")) trimmed.trimStart() else trimmed.replace(ansi, "")
        if (line.isEmpty()) return
        if (line.startsWith("{")) {
            try {
                val o = JSONObject(line)
                when (o.optString("t")) {
                    "status" -> synchronized(this) {
                        if (g == gen) {
                            val s = o.optString("v", "offline")
                            if (s == "online") {
                                attempt = 0
                                if (onlineSinceMs.value == null) onlineSinceMs.value = System.currentTimeMillis()
                            }
                            if (s != "offline") status.value = s   // "offline" diputuskan saat proses berhenti
                        }
                    }
                    "log" -> {
                        val t = o.optString("v")
                        addLog(t)
                    }
                    "chat" -> {
                        val t = o.optString("v")
                        val blocked = o.optBoolean("blocked", false)
                        val arr = o.optJSONArray("cmds")
                        val cmds = (0 until (arr?.length() ?: 0)).mapNotNull { i ->
                            val item = arr?.optJSONObject(i) ?: return@mapNotNull null
                            val cmd = item.optString("cmd").trim()
                            if (cmd.isEmpty()) null else ChatQuickCmd(cmd, item.optBoolean("run", false))
                        }
                        addChat(t, cmds)
                        if (!blocked) addLog(t)
                    }
                    "notify" -> {
                        val title = o.optString("title", "Pesan Pribadi")
                        val body = o.optString("body", "")
                        val sender = o.optString("sender", "").trim()
                        val replyCmd = o.optString("reply_cmd", "").trim()
                        if (body.isNotBlank()) {
                            BotService.notifyAlert(app, title, body, sender, replyCmd)
                        }
                    }
                    "complete" -> {
                        val id = o.optInt("id", 0)
                        if (id == expectedCompleteId) {
                            val arr = o.optJSONArray("items")
                            val items = (0 until (arr?.length() ?: 0)).mapNotNull { i ->
                                val it = arr?.optJSONObject(i) ?: return@mapNotNull null
                                val txt = it.optString("text")
                                if (txt.isEmpty()) null
                                else TabSuggestion(
                                    txt,
                                    if (it.isNull("tip")) null else it.optString("tip").ifBlank { null },
                                )
                            }
                            val start = o.optInt("start", 0)
                            val end = o.optInt("end", start)
                            completions.value = TabCompletionState(id, start, end, items)
                        }
                    }
                    "players" -> {
                        val a = o.optJSONArray("v")
                        val list = (0 until (a?.length() ?: 0)).map { i ->
                            val p = a!!.getJSONObject(i)
                            val name = p.optString("name")
                            PlayerRow(
                                p.optString("id", "").ifBlank { "$name#$i" },
                                name,
                                if (p.isNull("display")) name else p.optString("display", name),
                                if (p.isNull("ping")) null else p.optInt("ping"),
                                p.optBoolean("self"),
                                if (p.isNull("hash")) null else p.optString("hash").ifBlank { null },
                            )
                        }
                        TexCache.rememberHashes(list)
                        players.value = list
                    }
                    "inv" -> WebTabBus.publish("monitor", "inv", line)
                    "mon_status" -> WebTabBus.publish("monitor", "mon_status", line)
                    "mon_feed" -> WebTabBus.publish("monitor", "mon_feed", line)
                    "detail" -> WebTabBus.emitLive("monitor", "detail", line)
                    "web" -> {
                        val ch = o.optString("ch")
                        val k = o.optString("k", "state")
                        if (ch.isNotEmpty()) {
                            if (o.optBoolean("live", false)) WebTabBus.emitLive(ch, k, line)
                            else WebTabBus.publish(ch, k, line)
                        }
                    }
                    "storage" -> {
                        val m = o.optString("m")
                        o.optJSONObject("v")?.let { ModStorage.replace(m, it, fromUser = false) }
                    }
                }
                return
            } catch (_: Throwable) { }
        }
        addLog(line)
    }

    // dipanggil dalam keadaan terkunci
    private fun scheduleReconnect(g: Int) {
        if (wanted == null) return
        if (!Modules.bool("relogin", "enabled", true) || !Modules.bool("relogin", "auto_reconnect", true)) {
            addLog("sambung ulang dimatikan")
            wanted = null
            BotService.stop(app)
            return
        }
        val max = Modules.num("relogin", "max_reconnect", 0.0).toInt()
        if (max > 0 && attempt >= max) {
            addLog("batas sambung ulang tercapai")
            wanted = null
            BotService.stop(app)
            return
        }
        val base = Modules.num("relogin", "reconnect_delay", 5.0).toLong().coerceAtLeast(1L)
        val delay = minOf(60L, base * (attempt + 1))
        attempt++
        status.value = "reconnecting"
        addLog("menyambung ulang dalam $delay detik (percobaan $attempt)")
        sched.schedule(Runnable {
            synchronized(this) {
                if (g == gen && wanted != null) launch(++gen)
            }
        }, delay, TimeUnit.SECONDS)
    }
}
