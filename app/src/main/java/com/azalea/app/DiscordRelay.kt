package com.azalea.app

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Pengirim log/status ke Discord Webhook per profil server.
 * Aturan utama:
 * - Setiap server (host:port) maksimal memiliki 1 sesi utama (owner) yang mengirim ke Discord.
 * - Jika sesi utama putus/offline, kepemilikan otomatis berpindah ke sesi aktif lain di server yang sama.
 * - Setiap server boleh punya banyak webhook (mis. per channel) dengan filter include/exclude sendiri.
 * - URL webhook tidak pernah dicetak ke log.
 */
object DiscordRelay {
    private val JSON_TYPE = "application/json; charset=utf-8".toMediaType()
    private val ALLOWED_HOSTS = setOf(
        "discord.com",
        "discordapp.com",
        "canary.discord.com",
        "ptb.discord.com",
    )
    private const val MAX_CHUNK = 1850
    private const val BATCH_DELAY_MS = 2500L
    private const val MAX_QUEUE_LINES = 80

    private val client = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(15, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build()

    private val exec = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "discord-relay").apply { isDaemon = true }
    }

    private val owners = ConcurrentHashMap<String, String>() // normalized serverKey -> sessionId
    private val lastPlayersBySession = ConcurrentHashMap<String, Map<String, String>>() // sessionId -> (lowerName -> name)
    private const val MAX_DIFF_BURST = 15

    private class PendingBatch(
        var url: String,
        var webhookName: String,
        var senderLabel: String,
        val lines: ArrayList<String> = ArrayList(),
        var scheduled: Boolean = false,
    )

    private val queues = HashMap<String, PendingBatch>() // webhook.id -> batch

    private fun normKey(host: String, port: Int): String =
        "${host.trim().lowercase(Locale.ROOT)}:$port"

    fun isValidWebhookUrl(raw: String): Boolean {
        val u = raw.trim()
        if (!u.startsWith("https://")) return false
        return try {
            val uri = java.net.URI(u)
            val host = uri.host?.lowercase(Locale.ROOT) ?: return false
            val path = uri.path ?: return false
            host in ALLOWED_HOSTS && path.startsWith("/api/webhooks/")
        } catch (_: Throwable) {
            false
        }
    }

    private fun resolveWebhooks(session: BotSession): List<DiscordWebhook> {
        val all = Store.servers()
        val key = normKey(session.server.host, session.server.port)
        val match = all.firstOrNull { it.id == session.server.id }
            ?: all.firstOrNull { normKey(it.host, it.port) == key }
        return match?.discordWebhooks?.filter { it.enabled && isValidWebhookUrl(it.url) } ?: emptyList()
    }

    fun reconcileOwners(allSessions: List<BotSession>) {
        val byKey = allSessions.groupBy { normKey(it.server.host, it.server.port) }
        for (k in owners.keys.toList()) {
            val list = byKey[k]
            if (list.isNullOrEmpty() || list.none { it.isActive() }) {
                owners.remove(k)
            }
        }
        for ((k, list) in byKey) {
            val curId = owners[k]
            val cur = if (curId != null) list.firstOrNull { it.id == curId && it.isActive() } else null
            if (cur == null) {
                val next = list.firstOrNull { it.status.value == "online" }
                    ?: list.firstOrNull { it.isActive() }
                if (next != null) owners[k] = next.id
            }
        }
    }

    private fun isOwner(session: BotSession): Boolean {
        val k = normKey(session.server.host, session.server.port)
        val cur = owners[k]
        if (cur == session.id) return true
        if (cur == null && session.isActive()) {
            owners.putIfAbsent(k, session.id)
            return owners[k] == session.id
        }
        val ownerStillActive = Core.sessions.value.any { it.id == cur && it.isActive() }
        if (!ownerStillActive && session.isActive()) {
            owners[k] = session.id
            return true
        }
        return false
    }

    fun onStatus(session: BotSession, newStatus: String, note: String = "") {
        val k = normKey(session.server.host, session.server.port)
        val wasOwner = owners[k] == session.id || isOwner(session)
        if (!wasOwner) return
        val hooks = resolveWebhooks(session).filter { it.sendStatus }
        if (hooks.isEmpty()) {
            if (newStatus == "offline" && !session.isWanted()) {
                owners.remove(k, session.id)
            }
            return
        }
        val icon = when (newStatus) {
            "online" -> "🟢"
            "reconnecting" -> "🟡"
            "connecting" -> "🔵"
            else -> "🔴"
        }
        val suffix = if (note.isNotBlank()) " ($note)" else ""
        val msg = "$icon **${statusLabel(newStatus)}** — `${session.account.username}` @ ${session.server.name}$suffix"
        val sender = "${session.account.username} · ${session.server.name}".take(80)
        for (h in hooks) {
            enqueue(h, sender, msg, immediate = (newStatus == "offline" || newStatus == "online"))
        }
        if (newStatus == "offline" || newStatus == "reconnecting") {
            lastPlayersBySession.remove(session.id)
        }
        if (newStatus == "offline" && !session.isWanted()) {
            owners.remove(k, session.id)
        }
    }

    fun onPlayers(session: BotSession, list: List<PlayerRow>) {
        if (list.isEmpty()) return
        val selfLower = session.account.username.trim().lowercase(Locale.ROOT)
        val cur = LinkedHashMap<String, String>(list.size)
        for (p in list) {
            val nm = p.name.trim()
            if (nm.isEmpty() || p.self) continue
            val low = nm.lowercase(Locale.ROOT)
            if (low == selfLower) continue
            cur[low] = nm
        }
        val prev = lastPlayersBySession.put(session.id, cur)
        // Snapshot awal setelah login: simpan sebagai baseline tanpa spam join
        if (prev == null) return
        if (!isOwner(session)) return
        val hooks = resolveWebhooks(session).filter { it.sendJoinLeave }
        if (hooks.isEmpty()) return

        val joined = cur.entries.filter { it.key !in prev }.map { it.value }
        val left = prev.entries.filter { it.key !in cur }.map { it.value }
        if (joined.isEmpty() && left.isEmpty()) return
        // Hindari spam massal saat pindah lobby / server proxy
        if (joined.size + left.size > MAX_DIFF_BURST) return

        val sender = "${session.account.username} · ${session.server.name}".take(80)
        for (h in hooks) {
            val watch = splitTerms(h.joinLeaveFilter, false).map { it.lowercase(Locale.ROOT) }.toSet()
            val jFiltered = if (watch.isEmpty()) joined else joined.filter { it.lowercase(Locale.ROOT) in watch }
            val lFiltered = if (watch.isEmpty()) left else left.filter { it.lowercase(Locale.ROOT) in watch }
            if (jFiltered.isNotEmpty()) {
                val label = if (jFiltered.size == 1) "Join" else "Join (${jFiltered.size})"
                enqueue(h, sender, "➕ **$label**: ${jFiltered.joinToString(", ")}", immediate = false)
            }
            if (lFiltered.isNotEmpty()) {
                val label = if (lFiltered.size == 1) "Leave" else "Leave (${lFiltered.size})"
                enqueue(h, sender, "➖ **$label**: ${lFiltered.joinToString(", ")}", immediate = false)
            }
        }
    }

    fun clearSession(sessionId: String) {
        lastPlayersBySession.remove(sessionId)
    }

    fun onChat(session: BotSession, rawText: String, blocked: Boolean) {
        if (!isOwner(session)) return
        val hooks = resolveWebhooks(session).filter { it.sendChat }
        if (hooks.isEmpty()) return
        val clean = Ansi.strip(rawText).replace("\r", "").trim()
        if (clean.isEmpty()) return
        val sender = "${session.account.username} · ${session.server.name}".take(80)
        for (h in hooks) {
            if (h.onlyWhenUnblocked && blocked) continue
            if (!matchesFilter(clean, h)) continue
            enqueue(h, sender, clean, immediate = false)
        }
    }

    private fun splitTerms(raw: String, useRegex: Boolean): List<String> {
        val sep = if (useRegex) Regex("[\n;]+") else Regex("[,\n]+")
        return raw.split(sep).map { it.trim() }.filter { it.isNotEmpty() }
    }

    internal fun matchesFilter(text: String, hook: DiscordWebhook): Boolean {
        val inc = splitTerms(hook.include, hook.useRegex)
        val exc = splitTerms(hook.exclude, hook.useRegex)
        val lower = text.lowercase(Locale.ROOT)
        if (inc.isNotEmpty()) {
            val hit = if (hook.useRegex) {
                inc.any { pat ->
                    try { Regex(pat, RegexOption.IGNORE_CASE).containsMatchIn(text) } catch (_: Throwable) { false }
                }
            } else {
                inc.any { lower.contains(it.lowercase(Locale.ROOT)) }
            }
            if (!hit) return false
        }
        if (exc.isNotEmpty()) {
            val bad = if (hook.useRegex) {
                exc.any { pat ->
                    try { Regex(pat, RegexOption.IGNORE_CASE).containsMatchIn(text) } catch (_: Throwable) { false }
                }
            } else {
                exc.any { lower.contains(it.lowercase(Locale.ROOT)) }
            }
            if (bad) return false
        }
        return true
    }

    private fun enqueue(hook: DiscordWebhook, sender: String, line: String, immediate: Boolean) {
        val safeLine = line.take(MAX_CHUNK)
        var flushNow = false
        synchronized(queues) {
            val batch = queues.getOrPut(hook.id) {
                PendingBatch(hook.url.trim(), hook.name.ifBlank { "webhook" }, sender)
            }
            batch.url = hook.url.trim()
            batch.webhookName = hook.name.ifBlank { "webhook" }
            batch.senderLabel = sender
            batch.lines.add(safeLine)
            while (batch.lines.size > MAX_QUEUE_LINES) {
                batch.lines.removeAt(0)
            }
            val totalLen = batch.lines.sumOf { it.length + 1 }
            if (immediate || totalLen >= 1450) {
                if (!batch.scheduled) {
                    batch.scheduled = true
                    flushNow = true
                }
            } else if (!batch.scheduled) {
                batch.scheduled = true
                exec.schedule({ flushBatch(hook.id) }, BATCH_DELAY_MS, TimeUnit.MILLISECONDS)
            }
        }
        if (flushNow) {
            exec.execute { flushBatch(hook.id) }
        }
    }

    private fun flushBatch(hookId: String) {
        val url: String
        val whName: String
        val sender: String
        val lines: List<String>
        synchronized(queues) {
            val batch = queues[hookId] ?: return
            batch.scheduled = false
            if (batch.lines.isEmpty()) return
            url = batch.url
            whName = batch.webhookName
            sender = batch.senderLabel
            lines = batch.lines.toList()
            batch.lines.clear()
        }
        val chunks = ArrayList<String>()
        val sb = StringBuilder()
        for (l in lines) {
            if (sb.isNotEmpty() && sb.length + 1 + l.length > MAX_CHUNK) {
                chunks.add(sb.toString())
                sb.setLength(0)
            }
            if (sb.isNotEmpty()) sb.append('\n')
            sb.append(l)
        }
        if (sb.isNotEmpty()) chunks.add(sb.toString())
        for (chunk in chunks) {
            postOnce(url, whName, sender, chunk, allowRetry = true)
        }
    }

    private fun postOnce(url: String, whName: String, sender: String, content: String, allowRetry: Boolean): Pair<Boolean, String> {
        val payload = JSONObject()
            .put("username", sender.ifBlank { "Azalea" }.take(80))
            .put("content", content.take(2000))
            .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
            .toString()
        val req = Request.Builder()
            .url(url)
            .post(payload.toRequestBody(JSON_TYPE))
            .build()
        return try {
            client.newCall(req).execute().use { resp ->
                if (resp.isSuccessful) {
                    true to "OK"
                } else if (resp.code == 429 && allowRetry) {
                    val bodyStr = try { resp.body?.string().orEmpty() } catch (_: Throwable) { "" }
                    val sec = try { JSONObject(bodyStr).optDouble("retry_after", 1.5) } catch (_: Throwable) { 1.5 }
                    val waitMs = (sec * 1000.0).toLong().coerceIn(500L, 10_000L)
                    Thread.sleep(waitMs)
                    postOnce(url, whName, sender, content, allowRetry = false)
                } else {
                    Core.appLog("Discord [$whName]: gagal HTTP ${resp.code}")
                    false to "HTTP ${resp.code}"
                }
            }
        } catch (e: Throwable) {
            Core.appLog("Discord [$whName]: ${e.javaClass.simpleName}")
            false to (e.javaClass.simpleName)
        }
    }

    fun sendTest(webhook: DiscordWebhook, serverName: String, onResult: (Boolean, String) -> Unit) {
        val url = webhook.url.trim()
        if (!isValidWebhookUrl(url)) {
            onResult(false, "URL webhook Discord tidak valid")
            return
        }
        val label = webhook.name.ifBlank { "webhook" }
        val srv = serverName.ifBlank { "Server" }
        exec.execute {
            val res = postOnce(url, label, "Azalea · $srv".take(80), "✅ Tes koneksi webhook **$label** berhasil ($srv).", allowRetry = false)
            onResult(res.first, res.second)
        }
    }
}
