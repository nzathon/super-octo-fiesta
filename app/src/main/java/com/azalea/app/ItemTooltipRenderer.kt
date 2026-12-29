package com.azalea.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.ceil
import kotlin.math.max

/**
 * Renderer tooltip item ala Minecraft (PNG untuk embed Discord + cache ikon item blocksitems.com).
 */
object ItemTooltipRenderer {
    private val sgrRegex = Regex("\u001B\\[([0-9;]*)m")
    private val anyCsiRegex = Regex("\u001B\\[[0-9;]*[A-Za-z]")
    private val legacyRegex = Regex("§([0-9a-fk-orA-FK-OR])")
    private val safeIdRegex = Regex("^[a-z0-9_./-]+$")

    private val basicColors = intArrayOf(
        0xFF000000.toInt(), 0xFFAA0000.toInt(), 0xFF00AA00.toInt(), 0xFFFFAA00.toInt(),
        0xFF5555FF.toInt(), 0xFFAA00AA.toInt(), 0xFF00AAAA.toInt(), 0xFFAAAAAA.toInt(),
        0xFF555555.toInt(), 0xFFFF5555.toInt(), 0xFF55FF55.toInt(), 0xFFFFFF55.toInt(),
        0xFF5555FF.toInt(), 0xFFFF55FF.toInt(), 0xFF55FFFF.toInt(), 0xFFFFFFFF.toInt(),
    )

    private val itemIconCache = ConcurrentHashMap<String, ImageBitmap>()

    data class StyledRun(
        val text: String,
        val color: Int,
        val bold: Boolean = false,
        val italic: Boolean = false,
        val underline: Boolean = false,
        val strike: Boolean = false,
    )

    fun shortItemId(id: String): String {
        val cleaned = id.trim().lowercase(Locale.ROOT).removePrefix("minecraft:")
        return if (safeIdRegex.matches(cleaned)) cleaned else cleaned.replace(Regex("[^a-z0-9_./-]"), "")
    }

    fun itemIconUrl(id: String): String {
        val short = shortItemId(id)
        if (short.isEmpty()) return ""
        return "https://blocksitems.com/api/v2/items/minecraft:$short/icon.png?size=128"
    }

    fun humanizeItemId(id: String): String {
        val short = shortItemId(id).substringAfterLast('/')
        if (short.isEmpty()) return "Item"
        return short.split('_')
            .filter { it.isNotEmpty() }
            .joinToString(" ") { p -> p.replaceFirstChar { it.uppercaseChar() } }
    }

    fun rarityColor(rarity: String): Int = when (rarity.trim().lowercase(Locale.ROOT)) {
        "uncommon" -> 0xFFFF55
        "rare" -> 0x55FFFF
        "epic" -> 0xFF55FF
        else -> 0xFFFFFF
    }

    fun displayTitle(item: ChatItem): String {
        val base = item.namePlain.trim()
            .ifBlank { Ansi.strip(item.nameAnsi).trim() }
            .ifBlank { humanizeItemId(item.id) }
        return if (item.count > 1) "$base ×${item.count}" else base
    }

    suspend fun loadItemIcon(ctx: Context, id: String): ImageBitmap? {
        val url = itemIconUrl(id)
        if (url.isEmpty()) return null
        itemIconCache[url]?.let { return it }
        return withContext(Dispatchers.IO) {
            val bytes = TexCache.fetchPngBytes(ctx, url) ?: return@withContext null
            val bmp = try {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            } catch (_: Throwable) {
                null
            } ?: return@withContext null
            val img = bmp.asImageBitmap()
            itemIconCache[url] = img
            img
        }
    }

    private fun color256(n: Int): Int = when {
        n < 16 -> basicColors[n]
        n < 232 -> {
            val v = n - 16
            val lv = intArrayOf(0, 95, 135, 175, 215, 255)
            (0xFF shl 24) or (lv[v / 36] shl 16) or (lv[(v / 6) % 6] shl 8) or lv[v % 6]
        }
        else -> {
            val g = 8 + (n - 232) * 10
            (0xFF shl 24) or (g shl 16) or (g shl 8) or g
        }
    }

    private fun legacyColor(code: Char): Int? = when (code.lowercaseChar()) {
        '0' -> 0xFF000000.toInt()
        '1' -> 0xFF0000AA.toInt()
        '2' -> 0xFF00AA00.toInt()
        '3' -> 0xFF00AAAA.toInt()
        '4' -> 0xFFAA0000.toInt()
        '5' -> 0xFFAA00AA.toInt()
        '6' -> 0xFFFFAA00.toInt()
        '7' -> 0xFFAAAAAA.toInt()
        '8' -> 0xFF555555.toInt()
        '9' -> 0xFF5555FF.toInt()
        'a' -> 0xFF55FF55.toInt()
        'b' -> 0xFF55FFFF.toInt()
        'c' -> 0xFFFF5555.toInt()
        'd' -> 0xFFFF55FF.toInt()
        'e' -> 0xFFFFFF55.toInt()
        'f' -> 0xFFFFFFFF.toInt()
        else -> null
    }

    fun parseRuns(input: String, defaultColor: Int = 0xFFFFFFFF.toInt()): List<StyledRun> {
        val cleaned = input.replace(Regex("\u001B\\[[0-9;]*[A-Za-ln-z]"), "").replace("\r", "")
        val out = ArrayList<StyledRun>()
        var color = defaultColor
        var bold = false
        var italic = false
        var underline = false
        var strike = false

        fun emitWithLegacy(seg: String) {
            if (seg.isEmpty()) return
            var pos = 0
            for (m in legacyRegex.findAll(seg)) {
                if (m.range.first > pos) {
                    out.add(StyledRun(seg.substring(pos, m.range.first), color, bold, italic, underline, strike))
                }
                val ch = m.groupValues[1][0].lowercaseChar()
                val lc = legacyColor(ch)
                when {
                    lc != null -> {
                        color = lc
                        bold = false
                        italic = false
                        underline = false
                        strike = false
                    }
                    ch == 'l' -> bold = true
                    ch == 'o' -> italic = true
                    ch == 'n' -> underline = true
                    ch == 'm' -> strike = true
                    ch == 'r' -> {
                        color = defaultColor
                        bold = false
                        italic = false
                        underline = false
                        strike = false
                    }
                }
                pos = m.range.last + 1
            }
            if (pos < seg.length) {
                out.add(StyledRun(seg.substring(pos), color, bold, italic, underline, strike))
            }
        }

        var last = 0
        for (m in sgrRegex.findAll(cleaned)) {
            emitWithLegacy(cleaned.substring(last, m.range.first))
            last = m.range.last + 1
            val codes = m.groupValues[1].split(";").map { it.toIntOrNull() ?: 0 }.ifEmpty { listOf(0) }
            var i = 0
            while (i < codes.size) {
                when (val k = codes[i]) {
                    0 -> {
                        color = defaultColor
                        bold = false
                        italic = false
                        underline = false
                        strike = false
                    }
                    1 -> bold = true
                    3 -> italic = true
                    4 -> underline = true
                    9 -> strike = true
                    22 -> bold = false
                    23 -> italic = false
                    24 -> underline = false
                    29 -> strike = false
                    39 -> color = defaultColor
                    in 30..37 -> color = basicColors[k - 30]
                    in 90..97 -> color = basicColors[k - 90 + 8]
                    38 -> {
                        if (codes.getOrNull(i + 1) == 2 && i + 4 < codes.size) {
                            val r = codes[i + 2].coerceIn(0, 255)
                            val g = codes[i + 3].coerceIn(0, 255)
                            val b = codes[i + 4].coerceIn(0, 255)
                            color = (0xFF shl 24) or (r shl 16) or (g shl 8) or b
                            i += 4
                        } else if (codes.getOrNull(i + 1) == 5 && i + 2 < codes.size) {
                            color = color256(codes[i + 2].coerceIn(0, 255))
                            i += 2
                        }
                    }
                }
                i++
            }
        }
        emitWithLegacy(cleaned.substring(last))
        return out
    }

    private fun buildLines(item: ChatItem): List<List<StyledRun>> {
        val lines = ArrayList<List<StyledRun>>()
        val titleDefColor = (0xFF shl 24) or ((item.color ?: rarityColor(item.rarity)) and 0xFFFFFF)
        val rawTitle = item.nameAnsi.ifBlank { humanizeItemId(item.id) }
        val titleRuns = parseRuns(rawTitle, titleDefColor).toMutableList()
        if (item.count > 1) {
            titleRuns.add(StyledRun(" ×${item.count}", 0xFFAAAAAA.toInt(), bold = false))
        }
        lines.add(titleRuns)

        val lorePlainJoined = item.loreAnsi.joinToString("\n") { Ansi.strip(it).lowercase(Locale.ROOT) }
        for (e in item.enchants) {
            val low = e.lowercase(Locale.ROOT)
            if (lorePlainJoined.contains(low)) continue
            lines.add(listOf(StyledRun(e, 0xFFAAAAAA.toInt())))
        }
        for (l in item.loreAnsi) {
            lines.add(parseRuns(l, 0xFFAA00AA.toInt()))
        }
        if (item.maxDamage > 0) {
            val rem = (item.maxDamage - item.damage).coerceAtLeast(0)
            lines.add(listOf(StyledRun("Durability: $rem / ${item.maxDamage}", 0xFFFFFFFF.toInt())))
        }
        if (item.id.isNotBlank()) {
            val fullId = if (item.id.contains(':')) item.id else "minecraft:${item.id}"
            lines.add(listOf(StyledRun(fullId, 0xFF555555.toInt())))
        }
        if (item.compCount > 0) {
            lines.add(listOf(StyledRun("Components: ${item.compCount}", 0xFF555555.toInt())))
        }
        return lines
    }

    fun renderPng(item: ChatItem): ByteArray? {
        return try {
            val lines = buildLines(item)
            val fontSize = 26f
            val lineHeight = 34f
            val titleGap = 6f
            val padX = 24f
            val padY = 18f
            val borderW = 4f
            val outerPad = 6f

            val basePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                textSize = fontSize
                typeface = Typeface.MONOSPACE
            }
            val shadowPaint = Paint(basePaint)

            fun styleTypeface(bold: Boolean, italic: Boolean): Typeface = when {
                bold && italic -> Typeface.create(Typeface.MONOSPACE, Typeface.BOLD_ITALIC)
                bold -> Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
                italic -> Typeface.create(Typeface.MONOSPACE, Typeface.ITALIC)
                else -> Typeface.MONOSPACE
            }

            var maxTextW = 280f
            for (row in lines) {
                var w = 0f
                for (run in row) {
                    basePaint.typeface = styleTypeface(run.bold, run.italic)
                    w += basePaint.measureText(run.text)
                }
                maxTextW = max(maxTextW, w)
            }

            val totalW = ceil(maxTextW + (padX + outerPad) * 2).toInt().coerceIn(320, 1280)
            val hasExtra = lines.size > 1
            val contentH = lines.size * lineHeight + if (hasExtra) titleGap else 0f
            val totalH = ceil(contentH + (padY + outerPad) * 2).toInt().coerceIn(80, 1400)

            val bmp = Bitmap.createBitmap(totalW, totalH, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(bmp)

            // Outer dark background (#100010)
            val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = 0xF5100010.toInt()
                style = Paint.Style.FILL
            }
            val outerRect = RectF(0f, 0f, totalW.toFloat(), totalH.toFloat())
            canvas.drawRoundRect(outerRect, 12f, 12f, bgPaint)

            // Inner Minecraft purple gradient border (#5000FF -> #28007F)
            val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                style = Paint.Style.STROKE
                strokeWidth = borderW
                shader = LinearGradient(
                    0f, outerPad,
                    0f, totalH - outerPad,
                    0xFF5000FF.toInt(),
                    0xFF28007F.toInt(),
                    Shader.TileMode.CLAMP,
                )
            }
            val borderRect = RectF(outerPad, outerPad, totalW - outerPad, totalH - outerPad)
            canvas.drawRoundRect(borderRect, 8f, 8f, borderPaint)

            // Draw text rows with crisp MC drop shadow
            var y = outerPad + padY + fontSize
            for ((idx, row) in lines.withIndex()) {
                var x = outerPad + padX
                for (run in row) {
                    val tf = styleTypeface(run.bold, run.italic)
                    basePaint.typeface = tf
                    basePaint.isUnderlineText = run.underline
                    basePaint.isStrikeThruText = run.strike
                    basePaint.color = run.color

                    shadowPaint.typeface = tf
                    shadowPaint.isUnderlineText = run.underline
                    shadowPaint.isStrikeThruText = run.strike
                    shadowPaint.color = (0xFF shl 24) or
                        ((((run.color shr 16) and 0xFF) / 4) shl 16) or
                        ((((run.color shr 8) and 0xFF) / 4) shl 8) or
                        ((run.color and 0xFF) / 4)

                    canvas.drawText(run.text, x + 2.5f, y + 2.5f, shadowPaint)
                    canvas.drawText(run.text, x, y, basePaint)
                    x += basePaint.measureText(run.text)
                }
                y += lineHeight
                if (idx == 0 && hasExtra) {
                    y += titleGap
                }
            }

            val bos = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.PNG, 95, bos)
            bmp.recycle()
            bos.toByteArray()
        } catch (_: Throwable) {
            null
        }
    }

    fun fallbackMarkdown(item: ChatItem): String {
        val sb = StringBuilder()
        sb.append("```\n")
        sb.append(displayTitle(item)).append('\n')
        for (e in item.enchants) {
            sb.append(e).append('\n')
        }
        for (l in item.loreAnsi) {
            val clean = l.replace(anyCsiRegex, "").replace(legacyRegex, "").trim()
            if (clean.isNotEmpty()) sb.append(clean).append('\n')
        }
        if (item.maxDamage > 0) {
            val rem = (item.maxDamage - item.damage).coerceAtLeast(0)
            sb.append("Durability: $rem / ${item.maxDamage}\n")
        }
        if (item.id.isNotBlank()) {
            sb.append(if (item.id.contains(':')) item.id else "minecraft:${item.id}").append('\n')
        }
        if (item.compCount > 0) {
            sb.append("Components: ${item.compCount}\n")
        }
        sb.append("```")
        return sb.toString().take(1950)
    }
}
