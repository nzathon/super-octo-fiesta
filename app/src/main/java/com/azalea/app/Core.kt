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
import java.util.UUID
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

data class PlayerRow(val id: String, val name: String, val display: String, val ping: Int?, val self: Boolean, val hash: String? = null)

data class ChatQuickCmd(val cmd: String, val run: Boolean = false)

data class ChatItem(
    val id: String,
    val count: Int = 1,
    val nameAnsi: String = "",
    val namePlain: String = "",
    val color: Int? = null,
    val loreAnsi: List<String> = emptyList(),
    val enchants: List<String> = emptyList(),
    val rarity: String = "",
    val damage: Int = 0,
    val maxDamage: Int = 0,
    val compCount: Int = 0,
)

data class ChatLine(
    val id: Long,
    val text: String,
    val cmds: List<ChatQuickCmd> = emptyList(),
    val timeMs: Long = System.currentTimeMillis(),
    val items: List<ChatItem> = emptyList(),
)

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
 * Satu sesi bot mandiri (1 proses anak azalea-core).
 * Setiap sesi memiliki state status, log, chat, daftar pemain, tab completion, dan WebTabBus sendiri.
 */
class BotSession(
    val id: String,
    val server: Server,
    val account: Account,
    private val app: Context,
    private val sched: ScheduledExecutorService,
    private val onStateChanged: () -> Unit,
) {
    val serverKey: String get() = "${server.host}:${server.port}"
    val label: String get() = "${server.name} · ${account.username}"

    val status = MutableStateFlow("offline")        // offline | connecting | online | reconnecting
    val onlineSinceMs = MutableStateFlow<Long?>(null)
    val logs = MutableStateFlow<List<String>>(emptyList())
    val chat = MutableStateFlow<List<ChatLine>>(emptyList())
    val players = MutableStateFlow<List<PlayerRow>>(emptyList())
    val completions = MutableStateFlow(TabCompletionState())
    val webBus = WebTabBus()

    private val timeFmt = SimpleDateFormat("HH:mm:ss", Locale.getDefault())
    private val ansi = Regex("\u001B\\[[0-9;]*[A-Za-z]")

    private var wanted = false
    private var proc: Process? = null
    private var writer: BufferedWriter? = null
    private var gen = 0
    private var attempt = 0
    private val chatSeq = AtomicLong(0L)
    private var completeSeq = 1
    @Volatile
    private var expectedCompleteId = 0

    @Synchronized
    fun isWanted(): Boolean = wanted

    @Synchronized
    fun isActive(): Boolean = wanted || status.value != "offline"

    fun clearLogs() { synchronized(logs) { logs.value = emptyList() } }
    fun clearChat() { synchronized(chat) { chat.value = emptyList() } }

    fun addLog(text: String) {
        val stamp = synchronized(timeFmt) { timeFmt.format(Date()) }
        synchronized(logs) { logs.value = (logs.value + "$stamp $text").takeLast(400) }
    }

    private fun addChat(text: String, cmds: List<ChatQuickCmd>, items: List<ChatItem> = emptyList()) {
        val line = ChatLine(chatSeq.incrementAndGet(), text, cmds, items = items)
        synchronized(chat) { chat.value = (chat.value + line).takeLast(500) }
    }

    @Synchronized
    fun connect() {
        wanted = true
        onlineSinceMs.value = null
        attempt = 0
        launch(++gen)
        onStateChanged()
    }

    @Synchronized
    fun disconnect() {
        val wasRunning = isActive()
        wanted = false
        gen++
        killProc()
        status.value = "offline"
        onlineSinceMs.value = null
        players.value = emptyList()
        completions.value = TabCompletionState()
        webBus.clear()
        addLog("diputus oleh pengguna")
        if (wasRunning) {
            DiscordRelay.onStatus(this, "offline", "diputus pengguna")
            AiChat.onStatus(this, "offline")
        }
        DiscordRelay.clearSession(id)
        AiChat.clearSession(id)
        onStateChanged()
    }

    /** Hentikan proses inti dan tunggu hingga benar-benar berhenti sebelum binary ditimpa. */
    fun stopAndAwait(timeoutMs: Long = 1500L) {
        val oldProc: Process?
        synchronized(this) {
            wanted = false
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
            webBus.clear()
        }
        onStateChanged()
        if (oldProc != null) {
            try {
                if (!oldProc.waitFor(timeoutMs, TimeUnit.MILLISECONDS)) {
                    oldProc.destroyForcibly()
                    oldProc.waitFor(500, TimeUnit.MILLISECONDS)
                }
            } catch (_: Throwable) { }
        }
    }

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

    @Synchronized
    fun sendSetting(modId: String, key: String, value: Any) {
        try {
            writer?.apply {
                write(JSONObject().put("t", "set").put("m", modId).put("k", key).put("v", value).toString())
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
        if (!wanted) return
        killProc()
        status.value = if (attempt == 0) "connecting" else "reconnecting"
        Thread({ runBot(g) }, "bot-${id.take(6)}-$g").start()
    }

    private fun runBot(g: Int) {
        val bin = CorePack.resolveBinary(app)
        if (bin == null || !bin.exists()) {
            addLog("GAGAL: inti Azalea tidak ditemukan (coba import azalea-core-pack.zip)")
            Core.infoBad.value = true
            Core.info.value = "Inti Azalea tidak ditemukan"
            synchronized(this) { if (g == gen) { wanted = false; status.value = "offline" } }
            onStateChanged()
            return
        }
        addLog("inti aktif: " + if (CorePack.isUsingExternal(app)) "eksternal (${bin.name})" else "bawaan APK")
        var rhost = server.host
        var rport = server.port
        if (server.port == 25565) ServerPing.srv(server.host)?.let { rhost = it.first; rport = it.second }
        val ip: String? = try {
            java.net.InetAddress.getAllByName(rhost).sortedBy { it is java.net.Inet6Address }.firstOrNull()?.hostAddress
        } catch (_: Throwable) { null }
        if (ip == null) {
            addLog("gagal mencari alamat IP untuk $rhost (cek internet)")
            synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
            onStateChanged()
            return
        }
        if (rhost != server.host || rport != server.port) addLog("SRV: ${server.host} -> $rhost:$rport")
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
                        onStateChanged()
                        return
                    }
                } else {
                    addLog("gagal menjalankan inti: $errMsg")
                    CorePack.markExternalFailure(app, errMsg)
                    synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
                    onStateChanged()
                    return
                }
            } else {
                addLog("gagal menjalankan inti: $errMsg")
                synchronized(this) { if (g == gen) { status.value = "offline"; scheduleReconnect(g) } }
                onStateChanged()
                return
            }
        }
        synchronized(this) {
            if (g != gen) { p.destroy(); return }
            proc = p
            writer = p.outputStream.bufferedWriter()
            val cfg = JSONObject().put("host", server.host).put("port", server.port)
                .put("username", account.username).put("ip", ip).put("rport", rport)
                .put("modules", Store.modulesJson()).put("storage", ModStorage.all())
            try { writer?.apply { write(cfg.toString()); newLine(); flush() } } catch (_: Throwable) { }
        }
        addLog("menyambung ke ${server.host}:${server.port} sebagai ${account.username}")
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
            webBus.clear()
            addLog("bot berhenti (kode $code)")
            scheduleReconnect(g)
            DiscordRelay.onStatus(this, status.value, if (wanted) "kode $code" else "berhenti, kode $code")
            AiChat.onStatus(this, status.value)
        }
        onStateChanged()
    }

    private fun handleLine(g: Int, raw: String) {
        val trimmed = raw.trimEnd()
        val line = if (trimmed.trimStart().startsWith("{")) trimmed.trimStart() else trimmed.replace(ansi, "")
        if (line.isEmpty()) return
        if (line.startsWith("{")) {
            try {
                val o = JSONObject(line)
                when (o.optString("t")) {
                    "status" -> {
                        var changed = false
                        synchronized(this) {
                            if (g == gen) {
                                val s = o.optString("v", "offline")
                                if (s == "online") {
                                    attempt = 0
                                    if (onlineSinceMs.value == null) onlineSinceMs.value = System.currentTimeMillis()
                                }
                                if (s != "offline" && status.value != s) {
                                    status.value = s   // "offline" diputuskan saat proses berhenti
                                    changed = true
                                }
                            }
                        }
                        if (changed) {
                            onStateChanged()
                            if (status.value == "online") DiscordRelay.onStatus(this, "online")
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
                        val itemArr = o.optJSONArray("items")
                        val items = (0 until (itemArr?.length() ?: 0)).mapNotNull { i ->
                            val itObj = itemArr?.optJSONObject(i) ?: return@mapNotNull null
                            val idStr = itObj.optString("id").trim()
                            if (idStr.isEmpty()) return@mapNotNull null
                            val loreArr = itObj.optJSONArray("lore")
                            val loreList = (0 until (loreArr?.length() ?: 0)).map { j ->
                                loreArr?.optString(j).orEmpty()
                            }
                            val enchArr = itObj.optJSONArray("enchants")
                            val enchList = (0 until (enchArr?.length() ?: 0)).mapNotNull { j ->
                                enchArr?.optString(j)?.trim()?.takeIf { it.isNotEmpty() }
                            }
                            ChatItem(
                                id = idStr,
                                count = itObj.optInt("count", 1).coerceAtLeast(1),
                                nameAnsi = itObj.optString("name"),
                                namePlain = itObj.optString("name_plain"),
                                color = if (itObj.has("color")) itObj.optInt("color") else null,
                                loreAnsi = loreList,
                                enchants = enchList,
                                rarity = itObj.optString("rarity"),
                                damage = itObj.optInt("damage", 0),
                                maxDamage = itObj.optInt("max_damage", 0),
                                compCount = itObj.optInt("comp_count", 0),
                            )
                        }
                        addChat(t, cmds, items)
                        if (!blocked) addLog(t)
                        DiscordRelay.onChat(this, t, blocked, items)
                        AiChat.onChat(this, t, blocked)
                    }
                    "notify" -> {
                        val title = o.optString("title", "Pesan Pribadi")
                        val body = o.optString("body", "")
                        val sender = o.optString("sender", "").trim()
                        val replyCmd = o.optString("reply_cmd", "").trim()
                        if (body.isNotBlank()) {
                            BotService.notifyAlert(
                                ctx = app,
                                title = title,
                                body = body,
                                sender = sender,
                                replyCmd = replyCmd,
                                sessionId = id,
                                serverKey = serverKey,
                                selfUser = account.username,
                            )
                        }
                    }
                    "complete" -> {
                        val cid = o.optInt("id", 0)
                        if (cid == expectedCompleteId) {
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
                            completions.value = TabCompletionState(cid, start, end, items)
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
                        DiscordRelay.onPlayers(this, list)
                        Core.syncActivePlayers()
                    }
                    "inv" -> webBus.publish("monitor", "inv", line)
                    "mon_status" -> webBus.publish("monitor", "mon_status", line)
                    "mon_feed" -> webBus.publish("monitor", "mon_feed", line)
                    "detail" -> webBus.emitLive("monitor", "detail", line)
                    "web" -> {
                        val ch = o.optString("ch")
                        val k = o.optString("k", "state")
                        if (ch.isNotEmpty()) {
                            if (o.optBoolean("live", false)) webBus.emitLive(ch, k, line)
                            else webBus.publish(ch, k, line)
                        }
                    }
                    "storage" -> {
                        val m = o.optString("m")
                        o.optJSONObject("v")?.let { ModStorage.replace(m, it, fromUser = false, sourceSessionId = id) }
                    }
                }
                return
            } catch (_: Throwable) { }
        }
        addLog(line)
    }

    // dipanggil dalam keadaan terkunci
    private fun scheduleReconnect(g: Int) {
        if (!wanted) return
        if (!Modules.bool("relogin", "enabled", true) || !Modules.bool("relogin", "auto_reconnect", true)) {
            addLog("sambung ulang dimatikan")
            wanted = false
            return
        }
        val max = Modules.num("relogin", "max_reconnect", 0.0).toInt()
        if (max > 0 && attempt >= max) {
            addLog("batas sambung ulang tercapai")
            wanted = false
            return
        }
        val base = Modules.num("relogin", "reconnect_delay", 5.0).toLong().coerceAtLeast(1L)
        val delay = minOf(60L, base * (attempt + 1))
        attempt++
        status.value = "reconnecting"
        addLog("menyambung ulang dalam $delay detik (percobaan $attempt)")
        sched.schedule(Runnable {
            synchronized(this) {
                if (g == gen && wanted) {
                    launch(++gen)
                    onStateChanged()
                }
            }
        }, delay, TimeUnit.SECONDS)
    }
}

/**
 * Pengelola multi-sesi Azalea (1 koneksi = 1 proses BotSession).
 * Setelan modul & storage tetap global dan disiarkan ke seluruh sesi aktif.
 */
object Core {
    val info = MutableStateFlow("Inti: Azalea (Rust)")
    val infoBad = MutableStateFlow(false)
    val sessions = MutableStateFlow<List<BotSession>>(emptyList())
    val activeSessionId = MutableStateFlow<String?>(null)
    val activeSummary = MutableStateFlow(0 to 0)     // (activeCount, onlineCount)
    val status = MutableStateFlow("offline")        // agregat untuk kompatibilitas CorePack / UI
    val onlineSinceMs = MutableStateFlow<Long?>(null)
    val logs = MutableStateFlow<List<String>>(emptyList())  // log aplikasi global
    val players = MutableStateFlow<List<PlayerRow>>(emptyList()) // hash pemain dari sesi aktif untuk tab Akun

    /** Azalea hanya mengerti satu versi Minecraft (yang ada di dalamnya); dropdown ini cuma tampilan. */
    val versions = MutableStateFlow(listOf("1.21.11", "1.21.8", "1.21.5", "1.21.4", "1.21.1", "1.20.6", "1.20.4", "1.19.4", "1.18.2", "1.16.5", "1.12.2", "1.8.8"))

    private lateinit var app: Context
    private val timeFmt = SimpleDateFormat("HH:mm:ss", Locale.getDefault())
    private val sched: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "core-sched").apply { isDaemon = true }
    }

    fun init(ctx: Context) {
        if (!::app.isInitialized) {
            app = ctx.applicationContext
            CorePack.refreshInfo(app)
            ModStorage.load()
            Modules.load(app)
        }
    }

    fun appLog(text: String) {
        val stamp = synchronized(timeFmt) { timeFmt.format(Date()) }
        synchronized(logs) { logs.value = (logs.value + "$stamp $text").takeLast(400) }
    }

    fun clearLogs() { synchronized(logs) { logs.value = emptyList() } }

    fun session(id: String?): BotSession? {
        if (id.isNullOrBlank()) return null
        return sessions.value.firstOrNull { it.id == id }
    }

    fun activeSession(): BotSession? {
        val list = sessions.value
        val cur = activeSessionId.value?.let { id -> list.firstOrNull { it.id == id } }
        return cur ?: list.firstOrNull { it.isActive() } ?: list.firstOrNull()
    }

    /** Koneksi aktif (server, akun), atau null jika tidak ada sesi aktif. */
    fun current(): Pair<Server, Account>? {
        val list = sessions.value
        val cur = activeSessionId.value?.let { id -> list.firstOrNull { it.id == id && it.isActive() } }
        val chosen = cur ?: list.firstOrNull { it.isActive() }
        return chosen?.let { it.server to it.account }
    }

    @Synchronized
    fun connect(sv: Server, acc: Account): BotSession {
        val key = "${sv.host.lowercase(Locale.ROOT)}:${sv.port}"
        val user = acc.username.trim().lowercase(Locale.ROOT)
        val existing = sessions.value.firstOrNull {
            "${it.server.host.lowercase(Locale.ROOT)}:${it.server.port}" == key &&
                it.account.username.trim().lowercase(Locale.ROOT) == user
        }
        val target = if (existing != null) {
            existing
        } else {
            val s = BotSession(
                id = UUID.randomUUID().toString(),
                server = sv,
                account = acc,
                app = app,
                sched = sched,
                onStateChanged = { onSessionStateChanged() },
            )
            sessions.value = sessions.value + s
            s
        }
        activeSessionId.value = target.id
        if (!target.isActive()) {
            target.connect()
        } else {
            onSessionStateChanged()
        }
        return target
    }

    fun selectSession(sessionId: String) {
        if (sessions.value.any { it.id == sessionId }) {
            activeSessionId.value = sessionId
            syncActivePlayers()
        }
    }

    fun disconnect(sessionId: String? = null) {
        val target = session(sessionId ?: activeSessionId.value) ?: return
        target.disconnect()
    }

    fun disconnectAll() {
        for (s in sessions.value.toList()) {
            if (s.isActive()) s.disconnect()
        }
    }

    @Synchronized
    fun removeSession(sessionId: String) {
        val target = sessions.value.firstOrNull { it.id == sessionId } ?: return
        target.disconnect()
        val next = sessions.value.filterNot { it.id == sessionId }
        sessions.value = next
        if (activeSessionId.value == sessionId) {
            activeSessionId.value = next.firstOrNull { it.isActive() }?.id ?: next.firstOrNull()?.id
        }
        syncActivePlayers()
        onSessionStateChanged()
    }

    /** Hentikan seluruh proses inti dan tunggu sampai selesai (dipakai CorePack saat import/reset). */
    fun stopAndAwait(timeoutMs: Long = 1500L) {
        for (s in sessions.value.toList()) {
            s.stopAndAwait(timeoutMs)
        }
        onSessionStateChanged()
    }

    fun send(text: String, sessionId: String? = null) {
        val target = if (sessionId != null) session(sessionId) else activeSession()
        target?.send(text)
    }

    /** Broadcast perubahan setelan modul ke semua sesi yang sedang berjalan. */
    fun sendSetting(id: String, key: String, value: Any) {
        for (s in sessions.value) {
            s.sendSetting(id, key, value)
        }
    }

    /** Broadcast perubahan storage ke semua sesi aktif (kecuali sumber update jika dari Rust). */
    fun sendStorage(m: String, obj: JSONObject, excludeSessionId: String? = null) {
        for (s in sessions.value) {
            if (excludeSessionId != null && s.id == excludeSessionId) continue
            s.sendStorage(m, obj)
        }
    }

    fun syncActivePlayers() {
        val list = sessions.value
        val combined = list.flatMap { it.players.value }
        players.value = combined
    }

    fun onSessionStateChanged() {
        val list = sessions.value
        val activeList = list.filter { it.isActive() }
        val onlineList = list.filter { it.status.value == "online" }
        val activeCount = activeList.size
        val onlineCount = onlineList.size
        activeSummary.value = activeCount to onlineCount

        status.value = when {
            onlineCount > 0 -> "online"
            activeList.any { it.status.value == "connecting" } -> "connecting"
            activeList.any { it.status.value == "reconnecting" } -> "reconnecting"
            activeCount > 0 -> "connecting"
            else -> "offline"
        }
        val act = activeSession()
        onlineSinceMs.value = if (act?.status?.value == "online") act.onlineSinceMs.value
        else onlineList.firstOrNull()?.onlineSinceMs?.value
        syncActivePlayers()

        DiscordRelay.reconcileOwners(list)
        AiChat.reconcileOwners(list)
        if (::app.isInitialized) {
            BotService.updateOrStop(app, activeCount, onlineCount)
        }
    }
}
