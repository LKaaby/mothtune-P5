package io.github.medinstead.mothtune

import java.text.CollationKey
import java.text.Collator
import java.util.Date
import kotlin.random.Random

private fun day(at: Long) = if (at <= 0) "" else java.text.DateFormat.getDateInstance(java.text.DateFormat.MEDIUM).format(Date(at * 1000))

/** What can be shown about a track. */
enum class Field(val label: String, val show: (Track) -> String) {
    TITLE("Title", { it.title }), ARTIST("Artist", { names(it.artist) }), ALBUM("Album", { it.album }), ALBUMARTIST("Album artist", { names(it.albumArtist) }),
    GENRE("Genre", { names(it.genre) }), YEAR("Year", { if (it.year > 0) "${it.year}" else "" }), NUMBER("Track number", { if (it.number > 0) "#${it.number}" else "" }),
    DISC("Disc", { if (it.disc > 0) "Disc ${it.disc}" else "" }), COMPOSER("Composer", { names(it.composer) }), PUBLISHER("Label", { it.label }), COMMENT("Comment", { it.comment }),
    DURATION("Length", { clock(it.duration) }), RATING("Rating", { if (it.rating > 0) "${it.rating}★" else "" }), PLAYS("Play count", { "${it.plays}×" }),
    LASTPLAYED("Last played", { day(it.lastPlayed) }), ADDED("Date added", { day(it.added) }), FORMAT("Format", { it.format.uppercase() }), BITRATE("Bitrate", { if (it.bitrate > 0) "${it.bitrate} kbps" else "" }),
    SAMPLERATE("Sample rate", { if (it.sampleRate > 0) "%.1f kHz".format(it.sampleRate / 1000.0) else "" }), SIZE("File size", { megabytes(it.size) }),
    FILENAME("File name", { it.file }), FOLDER("Folder", { it.folder.trimEnd('/').substringAfterLast('/') });

    val usable get() = this != RATING || Prefs.ratings
}

fun megabytes(b: Long) = if (b >= 1L shl 30) "%.1f GB".format(b / 1073741824.0) else "%.1f MB".format(b / 1048576.0)

/** Where tags appear; each place can be arranged in the settings. */
enum class Place(val label: String, val standard: List<Field>) {
    ROW_TITLE("Track lists: first line", listOf(Field.TITLE)),
    ROW_SUB("Track lists: second line", listOf(Field.ARTIST, Field.DURATION, Field.RATING)),
    ROW_END("Track lists: right side", listOf()),
    QUEUE_SUB("Queue: second line", listOf(Field.ARTIST, Field.DURATION, Field.RATING)),
    PLAYER_TITLE("Now playing: first line", listOf(Field.TITLE)),
    PLAYER_SUB("Now playing: second line", listOf(Field.ARTIST)),
    PLAYER_INFO("Now playing: small line", listOf(Field.FORMAT, Field.BITRATE, Field.SAMPLERATE)),
    MINI_SUB("Mini player: second line", listOf(Field.ARTIST)),
    WIDGET_SUB("Widget and notification: second line", listOf(Field.ARTIST));

    val first get() = this == ROW_TITLE || this == PLAYER_TITLE

    fun of(t: Track): String {
        val fields = Prefs.tags(this)
        val s = fields.filter { it.usable }.map { it.show(t) }.filter(String::isNotEmpty).joinToString(" · ")
        return s.ifEmpty { if (first) t.title else if (Field.ARTIST in fields) "Unknown artist" else "" }
    }
}

/** [key] is the engine's name of the field, for smart playlists. */
enum class Sort(val label: String, val key: String) {
    DEFAULT("Standard", "path_order"), TITLE("Title", "title"), ARTIST("Artist", "artist"), ALBUM("Album", "album"), ALBUMARTIST("Album artist", "albumartist"), GENRE("Genre", "genre"),
    YEAR("Year", "year"), NUMBER("Track number", "tracknumber"), DURATION("Length", "duration"), RATING("Rating", "rating"), PLAYS("Play count", "playcount"), LASTPLAYED("Last played", "last_played"),
    ADDED("Date added", "added"), FILENAME("File name", "filename"), FOLDER("Folder", "folder"), FORMAT("Format", "format"), BITRATE("Bitrate", "bitrate"), SIZE("File size", "size"), RANDOM("Random", "path_order");

    val usable get() = this != RATING || Prefs.ratings
}

data class Order(val by: Sort = Sort.DEFAULT, val desc: Boolean = false)

/** Changes when "Random" is chosen again. */
var randomSeed = System.nanoTime()

private class Keyed(val track: Track, val text: CollationKey?, val number: Double, val then: String) {
    val empty = text?.sourceString?.isEmpty() ?: false
}

/** Empty values come last in both directions; albums keep their track order. */
fun List<Track>.inOrder(o: Order): List<Track> {
    if (o.by == Sort.DEFAULT) return if (o.desc) reversed() else this
    if (o.by == Sort.RANDOM) return shuffled(Random(randomSeed))
    val collator = Collator.getInstance()
    fun text(t: Track): String? = when (o.by) {
        Sort.TITLE -> t.title
        Sort.ARTIST -> t.artist
        Sort.ALBUM -> t.album
        Sort.ALBUMARTIST -> t.albumArtist.ifEmpty { t.artist }
        Sort.GENRE -> t.genre
        Sort.FILENAME -> t.file
        Sort.FOLDER -> t.folder
        Sort.FORMAT -> t.format
        else -> null
    }
    fun number(t: Track): Double = when (o.by) {
        Sort.YEAR -> t.year.toDouble()
        Sort.NUMBER -> t.disc * 10000.0 + t.number
        Sort.DURATION -> t.duration
        Sort.RATING -> t.rating.toDouble()
        Sort.PLAYS -> t.plays.toDouble()
        Sort.LASTPLAYED -> t.lastPlayed.toDouble()
        Sort.ADDED -> t.added.toDouble()
        Sort.BITRATE -> t.bitrate.toDouble()
        Sort.SIZE -> t.size.toDouble()
        else -> 0.0
    }
    val main = Comparator<Keyed> { a, b -> if (a.text != null && b.text != null) a.text.compareTo(b.text) else a.number.compareTo(b.number) }
    return map { t -> Keyed(t, text(t)?.let(collator::getCollationKey), number(t), "%s %03d %05d %s".format(t.album.lowercase(), t.disc, t.number, t.title.lowercase())) }
        .sortedWith(compareBy<Keyed> { it.empty }.then(if (o.desc) main.reversed() else main).thenBy { it.then })
        .map { it.track }
}

/** Artists, albums, genres and years are pages made of tracks. */
class Group(val kind: Field, val name: String, val tracks: List<Track>)

val groupKinds = listOf(Field.ARTIST, Field.ALBUMARTIST, Field.ALBUM, Field.GENRE, Field.YEAR, Field.COMPOSER)

fun groupIcon(kind: Field) = when (kind) {
    Field.ALBUM -> R.drawable.ic_disc
    Field.GENRE -> R.drawable.ic_label
    Field.YEAR -> R.drawable.ic_calendar
    else -> R.drawable.ic_person
}

/** Several values in one tag are separated by ";", each gets the track. */
fun groupNames(t: Track, kind: Field): List<String> = when (kind) {
    Field.ARTIST -> t.artist.split(';')
    Field.ALBUMARTIST -> t.albumArtist.split(';')
    Field.GENRE -> t.genre.split(';')
    Field.COMPOSER -> t.composer.split(';')
    Field.ALBUM -> listOf(t.album)
    Field.YEAR -> listOf(if (t.year > 0) "${t.year}" else "")
    else -> listOf()
}.map(String::trim).filter(String::isNotEmpty)

fun groups(tracks: Collection<Track>, kind: Field): List<Group> {
    val by = HashMap<String, Pair<String, MutableList<Track>>>()
    for (t in tracks) for (n in groupNames(t, kind).distinctBy(String::lowercase)) by.getOrPut(n.lowercase()) { n to mutableListOf() }.second += t
    return by.values.map { (n, l) -> Group(kind, n, l) }
}

/** Groups and folders as a whole; what makes no sense for them goes by name. */
fun <T> List<T>.groupsInOrder(o: Order, name: (T) -> String, tracks: (T) -> List<Track>): List<T> {
    val collator = Collator.getInstance()
    val byName = map { it to collator.getCollationKey(name(it)) }.sortedBy { it.second }.map { it.first }
    val number: ((T) -> Double)? = when (o.by) {
        Sort.DURATION -> { g -> tracks(g).sumOf { it.duration } }
        Sort.PLAYS -> { g -> tracks(g).sumOf { it.plays }.toDouble() }
        Sort.ADDED -> { g -> tracks(g).maxOfOrNull { it.added }?.toDouble() ?: 0.0 }
        Sort.LASTPLAYED -> { g -> tracks(g).maxOfOrNull { it.lastPlayed }?.toDouble() ?: 0.0 }
        Sort.SIZE -> { g -> tracks(g).sumOf { it.size }.toDouble() }
        Sort.NUMBER -> { g -> tracks(g).size.toDouble() }
        Sort.YEAR -> { g -> tracks(g).maxOfOrNull { it.year }?.toDouble() ?: 0.0 }
        Sort.RATING -> { g -> tracks(g).filter { it.rating > 0 }.let { l -> if (l.isEmpty()) 0.0 else l.sumOf { it.rating }.toDouble() / l.size } }
        else -> null
    }
    if (o.by == Sort.RANDOM) return byName.shuffled(Random(randomSeed))
    if (number != null) return byName.map { it to number(it) }.let { l -> if (o.desc) l.sortedByDescending { it.second } else l.sortedBy { it.second } }.map { it.first }
    return if (o.desc && (o.by == Sort.TITLE || o.by == Sort.DEFAULT)) byName.reversed() else byName
}
