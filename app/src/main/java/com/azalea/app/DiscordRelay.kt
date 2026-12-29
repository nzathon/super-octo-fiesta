package com.azalea.app

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartBody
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
 * Pengirim log/status/join-leave ke Discord Webhook per profil server.
 * Aturan utama:
 * - Setiap server (host:port) maksimal memiliki 1 sesi utama (owner) yang mengirim ke Discord.
 * - Jika sesi utama putus/offline, kepemilikan otomatis berpindah ke sesi aktif lain di server yang sama.
 * - Nama default pengirim cukup username bot saja (tanpa nama server).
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
    private val NICK_TOKEN_REGEX = Regex("\\.?[A-Za-z0-9_]{2,16}")
    private const val DEFAULT_STEVE_AVATAR = "https://mc-heads.net/avatar/MHF_Steve/64"
    private const val MAX_CHUNK = 1850
    private const val BATCH_DELAY_MS = 2500L
    private const val MAX_QUEUE_LINES = 80
    private const val MAX_DIFF_BURST = 15
    private const val BASELINE_GRACE_MS = 6000L
    private const val EMBED_JOIN_COLOR = 0x57F287
    private const val EMBED_LEAVE_COLOR = 0xED4245

    private val client = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(15, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build()

    private val exec = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "discord-relay").apply { isDaemon = true }
    }

    private data class CachedPlayer(val name: String, val displayClean: String, val hash: String?)

    private val owners = ConcurrentHashMap<String, String>() // normalized serverKey -> sessionId
    private val lastPlayersBySession = ConcurrentHashMap<String, Map<String, CachedPlayer>>()
    private val suppressJoinLeaveUntil = ConcurrentHashMap<String, Long>()

    private data class BatchKey(val hookId: String, val sender: String, val avatarUrl: String)

    private class PendingBatch(
        var url: String,
        var webhookName: String,
        var senderLabel: String,
        var avatarUrl: String,
        val lines: ArrayList<String> = ArrayList(),
        var scheduled: Boolean = false,
    )

    private val queues = HashMap<BatchKey, PendingBatch>()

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

    private fun sanitizeWebhookUsername(raw: String, fallback: String): String {
        var s = Ansi.strip(raw).replace("\r", "").replace("\n", " ").trim()
        if (s.isEmpty()) s = fallback.trim().ifEmpty { "Azalea" }
        // Discord menolak kata "clyde" atau "discord" di nama webhook
        s = s.replace(Regex("(?i)clyde"), "clyd\u200be")
            .replace(Regex("(?i)discord"), "disc\u200bord")
        if (s.length < 2) s = "$s "
        return s.take(80)
    }

    private fun sanitizeAvatarUrl(raw: String?): String {
        val u = raw?.trim().orEmpty()
        return if (u.startsWith("https://") || u.startsWith("http://")) u else ""
    }

    private fun resolveAvatarUrl(nameOrDisplay: String, session: BotSession): String {
        val cleaned = Ansi.strip(nameOrDisplay).trim()
        if (cleaned.isEmpty()) return DEFAULT_STEVE_AVATAR
        val players = session.players.value
        val lowerCleaned = cleaned.lowercase(Locale.ROOT)
        // Token diurutkan dari kanan ke kiri agar nick asli dicek sebelum rank (dukung prefix '.' Bedrock)
        val tokens = NICK_TOKEN_REGEX.findAll(cleaned).map { it.value }.toList().asReversed()

        // 1. Exact match nama asli di tab list
        var match = players.firstOrNull { it.name.equals(cleaned, ignoreCase = true) }

        // 2. Match token nick (termasuk prefix '.' Geyser/Bedrock) di tab list
        if (match == null) {
            for (tok in tokens) {
                match = players.firstOrNull { it.name.equals(tok, ignoreCase = true) }
                if (match != null) break
            }
        }

        // 3. Match display name (untuk /nick atau format custom)
        if (match == null) {
            match = players.firstOrNull { p ->
                val d = Ansi.strip(p.display).trim().lowercase(Locale.ROOT)
                d.isNotEmpty() && (d == lowerCleaned || lowerCleaned.contains(d) || d.contains(lowerCleaned))
            }
        }

        // Prioritaskan hash skin terbaru dari tab list, lalu cache TexCache (sama seperti ChatTab)
        val matchName = match?.name?.trim().orEmpty()
        val matchHash = match?.hash?.trim().orEmpty()
            .ifEmpty { if (matchName.isNotEmpty()) TexCache.knownHashFor(matchName).orEmpty() else "" }
        if (matchHash.isNotEmpty()) {
            return "https://mc-heads.net/avatar/$matchHash/64"
        }

        // Jika belum ketemu di tab list (mis. chat lintas server / baru keluar), cek cache hash di TexCache
        for (tok in tokens) {
            val cachedHash = TexCache.knownHashFor(tok)?.trim().orEmpty()
            if (cachedHash.isNotEmpty()) {
                return "https://mc-heads.net/avatar/$cachedHash/64"
            }
        }

        if (matchName.isNotEmpty()) {
            return "https://mc-heads.net/avatar/$matchName/64"
        }
        // Fallback token nick terakhir (mc-heads.net otomatis kasih skin Mojang atau Steve)
        val fallbackTok = tokens.firstOrNull { it.any { ch -> ch.isLetter() || ch == '_' } }
            ?: tokens.firstOrNull()
        if (!fallbackTok.isNullOrBlank()) {
            return "https://mc-heads.net/avatar/$fallbackTok/64"
        }
        return DEFAULT_STEVE_AVATAR
    }

    private fun avatarUrlForPlayer(name: String, hash: String?): String {
        val n = name.trim()
        val h = hash?.trim().orEmpty()
            .ifEmpty { if (n.isNotEmpty()) TexCache.knownHashFor(n).orEmpty() else "" }
        if (h.isNotEmpty()) return "https://mc-heads.net/avatar/$h/64"
        return if (n.isNotEmpty()) "https://mc-heads.net/avatar/$n/64" else DEFAULT_STEVE_AVATAR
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
        if (!wasOwner) {
            if (newStatus == "offline" || newStatus == "reconnecting") {
                lastPlayersBySession.remove(session.id)
            }
            return
        }
        val hooks = resolveWebhooks(session).filter { it.sendStatus }
        if (hooks.isNotEmpty()) {
            val icon = when (newStatus) {
                "online" -> "\uD83D\uDFE2"
                "reconnecting" -> "\uD83D\uDFE1"
                "connecting" -> "\uD83D\uDD35"
                else -> "\uD83D\uDD34"
            }
            val suffix = if (note.isNotBlank()) " ($note)" else ""
            val msg = "$icon **${statusLabel(newStatus)}** — `${session.account.username}`$suffix"
            val sender = sanitizeWebhookUsername(session.account.username, "Azalea")
            for (h in hooks) {
                enqueue(h, sender, "", msg, immediate = (newStatus == "offline" || newStatus == "online"))
            }
        }
        if (newStatus == "offline" || newStatus == "reconnecting") {
            lastPlayersBySession.remove(session.id)
        }
        if (newStatus == "offline" && !session.isWanted()) {
            owners.remove(k, session.id)
        }
    }

    fun onPlayers(session: BotSession, list: List<PlayerRow>) {
        if (list.isEmpty()) {
            // Transfer sub-server (StartConfiguration/Login) mengirim list kosong: reset baseline agar
            // pemain di server tujuan tidak dianggap baru join semua.
            lastPlayersBySession.remove(session.id)
            suppressJoinLeaveUntil[session.id] = System.currentTimeMillis() + BASELINE_GRACE_MS
            return
        }
        val selfLower = session.account.username.trim().lowercase(Locale.ROOT)
        val cur = LinkedHashMap<String, CachedPlayer>(list.size)
        for (p in list) {
            val nm = p.name.trim()
            if (nm.isEmpty() || p.self) continue
            val low = nm.lowercase(Locale.ROOT)
            if (low == selfLower) continue
            cur[low] = CachedPlayer(nm, Ansi.strip(p.display).trim(), p.hash)
        }
        val now = System.currentTimeMillis()
        val prev = lastPlayersBySession.put(session.id, cur)
        // Snapshot awal setelah login atau pindah server: simpan sebagai baseline tanpa spam join
        if (prev == null) {
            suppressJoinLeaveUntil[session.id] = now + BASELINE_GRACE_MS
            return
        }
        val suppressUntil = suppressJoinLeaveUntil[session.id] ?: 0L
        if (now < suppressUntil) return
        if (!isOwner(session)) return
        val hooks = resolveWebhooks(session).filter { it.sendJoinLeave }
        if (hooks.isEmpty()) return

        val joined = cur.entries.filter { it.key !in prev }.map { it.value }
        val left = prev.entries.filter { it.key !in cur }.map { it.value }
        if (joined.isEmpty() && left.isEmpty()) return
        if (joined.size + left.size > MAX_DIFF_BURST) return

        val sender = sanitizeWebhookUsername(session.account.username, "Azalea")
        for (h in hooks) {
            val watch = h.joinLeaveFilter.split(Regex("[,\\n]+"))
                .map { it.trim().lowercase(Locale.ROOT) }
                .filter { it.isNotEmpty() }
                .toSet()
            val jFiltered = if (watch.isEmpty()) joined else joined.filter { it.name.lowercase(Locale.ROOT) in watch }
            val lFiltered = if (watch.isEmpty()) left else left.filter { it.name.lowercase(Locale.ROOT) in watch }
            for (p in jFiltered) {
                val iconUrl = avatarUrlForPlayer(p.name, p.hash)
                sendEmbedAsync(
                    hook = h,
                    sender = sender,
                    authorName = "${p.name} joined the server",
                    authorIconUrl = iconUrl,
                    color = EMBED_JOIN_COLOR,
                )
            }
            for (p in lFiltered) {
                val iconUrl = avatarUrlForPlayer(p.name, p.hash)
                sendEmbedAsync(
                    hook = h,
                    sender = sender,
                    authorName = "${p.name} left the server",
                    authorIconUrl = iconUrl,
                    color = EMBED_LEAVE_COLOR,
                )
            }
        }
    }

    fun clearSession(sessionId: String) {
        lastPlayersBySession.remove(sessionId)
        suppressJoinLeaveUntil.remove(sessionId)
    }

    private fun compilePattern(raw: String, forceRegex: Boolean): Regex? {
        val p = raw.trim()
        if (p.isEmpty()) return null
        if (forceRegex) {
            val unwrapped = if (p.length >= 2 && p.startsWith("/") && p.endsWith("/")) p.substring(1, p.length - 1) else p
            return try { Regex(unwrapped, RegexOption.IGNORE_CASE) } catch (_: Throwable) { null }
        }
        if (p.length >= 2 && p.startsWith("/") && p.endsWith("/")) {
            return try { Regex(p.substring(1, p.length - 1), RegexOption.IGNORE_CASE) } catch (_: Throwable) { null }
        }
        return null
    }

    private fun matchFilter(text: String, f: DiscordFilter): MatchResult? {
        val pat = f.pattern.trim()
        if (pat.isEmpty()) return null
        val rx = compilePattern(pat, forceRegex = f.useCustomProfile && f.useGroup && f.type == "whitelist")
        return if (rx != null) {
            rx.find(text)
        } else {
            if (text.contains(pat, ignoreCase = true)) {
                Regex(Regex.escape(pat), RegexOption.IGNORE_CASE).find(text)
            } else {
                null
            }
        }
    }

    fun onChat(session: BotSession, rawText: String, blocked: Boolean, items: List<ChatItem> = emptyList()) {
        if (!isOwner(session)) return
        val hooks = resolveWebhooks(session).filter { it.sendChat }
        if (hooks.isEmpty()) return
        val clean = Ansi.strip(rawText).replace("\r", "").trim()
        if (clean.isEmpty()) return
        val defaultSender = sanitizeWebhookUsername(session.account.username, "Azalea")

        for (h in hooks) {
            if (h.onlyWhenUnblocked && blocked) continue
            val blacklist = h.filters.filter { it.type == "blacklist" && it.pattern.isNotBlank() }
            if (blacklist.any { matchFilter(clean, it) != null }) continue

            val whitelist = h.filters.filter { it.type == "whitelist" && it.pattern.isNotBlank() }
            if (whitelist.isEmpty()) {
                val sendItems = h.sendShowItems && items.isNotEmpty()
                enqueue(h, defaultSender, "", clean, immediate = sendItems)
                if (sendItems) {
                    for (it in items.take(2)) {
                        sendItemEmbedAsync(h, defaultSender, "", it)
                    }
                }
                continue
            }

            var matchedRule: DiscordFilter? = null
            var matchRes: MatchResult? = null
            for (f in whitelist) {
                val m = matchFilter(clean, f)
                if (m != null) {
                    matchedRule = f
                    matchRes = m
                    break
                }
            }
            if (matchedRule == null || matchRes == null) continue

            var outSender = defaultSender
            var outAvatar = ""
            var outContent = clean

            if (matchedRule.useCustomProfile) {
                if (matchedRule.useGroup) {
                    val g1 = matchRes.groupValues.getOrNull(1)?.trim().orEmpty()
                    val g2 = matchRes.groupValues.getOrNull(2)?.trim().orEmpty()
                    if (g1.isNotEmpty() && matchRes.groupValues.size >= 3) {
                        outSender = sanitizeWebhookUsername(g1, defaultSender)
                        outAvatar = resolveAvatarUrl(g1, session)
                        outContent = g2.ifEmpty { clean }
                    }
                } else {
                    if (matchedRule.customName.isNotBlank()) {
                        outSender = sanitizeWebhookUsername(matchedRule.customName, defaultSender)
                    }
                    outAvatar = sanitizeAvatarUrl(matchedRule.customAvatarUrl)
                }
            }
            val sendItems = h.sendShowItems && items.isNotEmpty()
            enqueue(h, outSender, outAvatar, outContent, immediate = sendItems)
            if (sendItems) {
                for (it in items.take(2)) {
                    sendItemEmbedAsync(h, outSender, outAvatar, it)
                }
            }
        }
    }

    private fun enqueue(hook: DiscordWebhook, sender: String, avatarUrl: String, line: String, immediate: Boolean) {
        val safeLine = line.take(MAX_CHUNK)
        val key = BatchKey(hook.id, sender, avatarUrl)
        var flushNow = false
        synchronized(queues) {
            val batch = queues.getOrPut(key) {
                PendingBatch(hook.url.trim(), hook.name.ifBlank { "webhook" }, sender, avatarUrl)
            }
            batch.url = hook.url.trim()
            batch.webhookName = hook.name.ifBlank { "webhook" }
            batch.senderLabel = sender
            batch.avatarUrl = avatarUrl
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
                exec.schedule({ flushBatch(key) }, BATCH_DELAY_MS, TimeUnit.MILLISECONDS)
            }
        }
        if (flushNow) {
            exec.execute { flushBatch(key) }
        }
    }

    private fun flushBatch(key: BatchKey) {
        val url: String
        val whName: String
        val sender: String
        val avatarUrl: String
        val lines: List<String>
        synchronized(queues) {
            val batch = queues[key] ?: return
            batch.scheduled = false
            if (batch.lines.isEmpty()) {
                queues.remove(key)
                return
            }
            url = batch.url
            whName = batch.webhookName
            sender = batch.senderLabel
            avatarUrl = batch.avatarUrl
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
            val payload = JSONObject()
                .put("username", sender.ifBlank { "Azalea" }.take(80))
                .put("content", chunk.take(2000))
                .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
            if (avatarUrl.isNotBlank()) payload.put("avatar_url", avatarUrl)
            postPayload(url, whName, payload.toString(), allowRetry = true)
        }
    }

    private fun sendEmbedAsync(
        hook: DiscordWebhook,
        sender: String,
        authorName: String,
        authorIconUrl: String,
        color: Int,
    ) {
        val url = hook.url.trim()
        val whName = hook.name.ifBlank { "webhook" }
        exec.execute {
            val author = JSONObject().put("name", authorName.take(256))
            if (authorIconUrl.isNotBlank()) author.put("icon_url", authorIconUrl)
            val embed = JSONObject()
                .put("color", color)
                .put("author", author)
            val payload = JSONObject()
                .put("username", sender.ifBlank { "Azalea" }.take(80))
                .put("embeds", JSONArray().put(embed))
                .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
            postPayload(url, whName, payload.toString(), allowRetry = true)
        }
    }

    private fun sendItemEmbedAsync(
        hook: DiscordWebhook,
        sender: String,
        avatarUrl: String,
        item: ChatItem,
    ) {
        val url = hook.url.trim()
        val whName = hook.name.ifBlank { "webhook" }
        exec.execute {
            val title = ItemTooltipRenderer.displayTitle(item).take(256)
            val color = (item.color ?: ItemTooltipRenderer.rarityColor(item.rarity)) and 0xFFFFFF
            val iconUrl = ItemTooltipRenderer.itemIconUrl(item.id)
            val authorName = "$sender's Item".take(256)
            val author = JSONObject().put("name", authorName)
            if (avatarUrl.isNotBlank()) author.put("icon_url", avatarUrl)
            val embed = JSONObject()
                .put("color", color)
                .put("author", author)
                .put("title", title)
            if (iconUrl.isNotBlank()) {
                embed.put("thumbnail", JSONObject().put("url", iconUrl))
            }
            val png = ItemTooltipRenderer.renderPng(item)
            if (png != null && png.isNotEmpty()) {
                embed.put("image", JSONObject().put("url", "attachment://tooltip.png"))
                val payload = JSONObject()
                    .put("username", sender.ifBlank { "Azalea" }.take(80))
                    .put("embeds", JSONArray().put(embed))
                    .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
                if (avatarUrl.isNotBlank()) payload.put("avatar_url", avatarUrl)
                postMultipart(url, whName, payload.toString(), "tooltip.png", png, allowRetry = true)
            } else {
                embed.put("description", ItemTooltipRenderer.fallbackMarkdown(item))
                val payload = JSONObject()
                    .put("username", sender.ifBlank { "Azalea" }.take(80))
                    .put("embeds", JSONArray().put(embed))
                    .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
                if (avatarUrl.isNotBlank()) payload.put("avatar_url", avatarUrl)
                postPayload(url, whName, payload.toString(), allowRetry = true)
            }
        }
    }

    private fun postMultipart(
        url: String,
        whName: String,
        payloadJson: String,
        fileName: String,
        pngBytes: ByteArray,
        allowRetry: Boolean,
    ): Pair<Boolean, String> {
        val body = MultipartBody.Builder()
            .setType(MultipartBody.FORM)
            .addFormDataPart("payload_json", null, payloadJson.toRequestBody(JSON_TYPE))
            .addFormDataPart("files[0]", fileName, pngBytes.toRequestBody("image/png".toMediaType()))
            .build()
        val req = Request.Builder()
            .url(url)
            .post(body)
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
                    postMultipart(url, whName, payloadJson, fileName, pngBytes, allowRetry = false)
                } else {
                    Core.appLog("Discord [$whName]: gagal item HTTP ${resp.code}")
                    false to "HTTP ${resp.code}"
                }
            }
        } catch (e: Throwable) {
            Core.appLog("Discord [$whName]: ${e.javaClass.simpleName}")
            false to (e.javaClass.simpleName)
        }
    }

    private fun postPayload(url: String, whName: String, payloadJson: String, allowRetry: Boolean): Pair<Boolean, String> {
        val req = Request.Builder()
            .url(url)
            .post(payloadJson.toRequestBody(JSON_TYPE))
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
                    postPayload(url, whName, payloadJson, allowRetry = false)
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

    fun sendAiLog(
        session: BotSession,
        webhookId: String,
        ruleName: String,
        isAuto: Boolean,
        senderName: String,
        incomingMsg: String,
        aiReply: String,
    ) {
        val all = Store.servers()
        val key = normKey(session.server.host, session.server.port)
        val srv = all.firstOrNull { it.id == session.server.id }
            ?: all.firstOrNull { normKey(it.host, it.port) == key }
            ?: return
        val hook = srv.discordWebhooks.firstOrNull { it.id == webhookId && isValidWebhookUrl(it.url) } ?: return
        val url = hook.url.trim()
        val whName = hook.name.ifBlank { "webhook" }
        val sender = sanitizeWebhookUsername(session.account.username, "Azalea")
        val modeLabel = if (isAuto) "Auto-kirim" else "Draft"
        val color = if (isAuto) EMBED_JOIN_COLOR else 0x5865F2
        val safeIn = incomingMsg.replace("\r", "").replace("\n", " ").take(300)
        val safeOut = aiReply.replace("\r", "").replace("\n", " ").take(300)
        val desc = "**$senderName:** $safeIn\n**Balasan AI:** $safeOut"
        exec.execute {
            val embed = JSONObject()
                .put("color", color)
                .put("title", "AI Chat · $ruleName ($modeLabel)".take(256))
                .put("description", desc.take(2000))
            val payload = JSONObject()
                .put("username", sender)
                .put("embeds", JSONArray().put(embed))
                .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
                .toString()
            postPayload(url, whName, payload, allowRetry = true)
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
        val sender = sanitizeWebhookUsername(Core.activeSession()?.account?.username ?: "Azalea", "Azalea")
        exec.execute {
            val payload = JSONObject()
                .put("username", sender)
                .put("content", "\u2705 Tes koneksi webhook **$label** berhasil ($srv).")
                .put("allowed_mentions", JSONObject().put("parse", JSONArray()))
                .toString()
            val res = postPayload(url, label, payload, allowRetry = false)
            onResult(res.first, res.second)
        }
    }
}
