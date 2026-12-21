import Foundation

/// One emoji the picker and `:shortcode:` completion offer: a Unicode emoji with its names, or one
/// of the workspace's own (`CustomEmoji`, shown as an image and written `:name:`).
public struct EmojiChoice: Hashable, Sendable, Identifiable {
    /// What goes into text or a reaction: the emoji itself, or `:name:` for a custom one.
    public var value: String
    /// The primary name, without colons.
    public var name: String
    /// The custom emoji's image (`/api/files/…`); nil for Unicode.
    public var imageURL: String?
    public var id: String { value }
    public var isCustom: Bool { imageURL != nil }

    public init(value: String, name: String, imageURL: String?) {
        self.value = value
        self.name = name
        self.imageURL = imageURL
    }
}

/// The Unicode emoji Tangent names, in picker order, with the names `:shortcode:` completion
/// matches. Names follow the common lower-case, underscore-joined style; any other Unicode emoji
/// still works in text and reactions (typed, pasted or picked from the system's viewer).
public enum EmojiCatalog {
    public struct Entry: Hashable, Sendable {
        public let emoji: String
        public let names: [String]
        public let category: Category
    }

    public enum Category: String, CaseIterable, Sendable {
        case smileys, people, nature, food, activity, travel, objects, symbols
        public var title: String {
            switch self {
            case .smileys: "Smileys"
            case .people: "People"
            case .nature: "Nature"
            case .food: "Food and drink"
            case .activity: "Activity"
            case .travel: "Travel and places"
            case .objects: "Objects"
            case .symbols: "Symbols"
            }
        }
    }

    // Each line: emoji, then its names separated by spaces.
    private static let table: [(Category, String)] = [
        (.smileys, """
        😀 grinning
        😃 smiley
        😄 smile
        😁 grin
        😆 laughing satisfied
        😅 sweat_smile
        🤣 rofl rolling_on_the_floor_laughing
        😂 joy
        🙂 slightly_smiling_face
        🙃 upside_down_face
        🫠 melting_face
        😉 wink
        😊 blush
        😇 innocent
        🥰 smiling_face_with_three_hearts
        😍 heart_eyes
        🤩 star_struck
        😘 kissing_heart
        😋 yum
        😛 stuck_out_tongue
        😜 stuck_out_tongue_winking_eye
        🤪 zany_face
        🤑 money_mouth_face
        🤗 hugs hugging
        🤭 hand_over_mouth
        🤫 shushing_face
        🤔 thinking thinking_face
        🫡 saluting_face
        🤐 zipper_mouth_face
        🤨 raised_eyebrow
        😐 neutral_face
        😑 expressionless
        😶 no_mouth
        😏 smirk
        😒 unamused
        🙄 roll_eyes
        😬 grimacing
        😮‍💨 face_exhaling
        😌 relieved
        😔 pensive
        😪 sleepy
        😴 sleeping
        😷 mask
        🤒 face_with_thermometer
        🤯 exploding_head mind_blown
        🥳 partying_face
        🥸 disguised_face
        😎 sunglasses cool
        🤓 nerd_face
        🧐 monocle_face
        😕 confused
        🫤 face_with_diagonal_mouth
        😟 worried
        🙁 slightly_frowning_face
        😮 open_mouth
        😯 hushed
        😲 astonished
        😳 flushed
        🥺 pleading_face
        😦 frowning
        😧 anguished
        😨 fearful
        😰 cold_sweat
        😥 disappointed_relieved
        😢 cry
        😭 sob
        😱 scream
        😖 confounded
        😣 persevere
        😞 disappointed
        😓 sweat
        😩 weary
        😫 tired_face
        🥱 yawning_face
        😤 triumph
        😡 rage pout
        😠 angry
        🤬 cursing_face
        😈 smiling_imp
        💀 skull
        💩 poop hankey
        🤡 clown_face
        👻 ghost
        👽 alien
        🤖 robot
        😺 smiley_cat
        🙈 see_no_evil
        🙉 hear_no_evil
        🙊 speak_no_evil
        """),
        (.people, """
        👍 +1 thumbsup thumbs_up
        👎 -1 thumbsdown thumbs_down
        👏 clap
        🙌 raised_hands
        🫶 heart_hands
        👐 open_hands
        🤝 handshake
        🙏 pray thanks
        ✌️ v victory
        🤞 crossed_fingers
        🤟 love_you_gesture
        🤘 metal
        👌 ok_hand
        🤌 pinched_fingers
        👈 point_left
        👉 point_right
        👆 point_up_2
        👇 point_down
        ☝️ point_up
        ✋ raised_hand hand
        🤚 raised_back_of_hand
        👋 wave
        🤙 call_me_hand
        💪 muscle
        ✍️ writing_hand
        👀 eyes
        👁️ eye
        🧠 brain
        🫀 anatomical_heart
        👶 baby
        🧑‍💻 technologist
        👩‍💻 woman_technologist
        👨‍💻 man_technologist
        🧑‍🔬 scientist
        🧑‍🎨 artist
        🧑‍🚀 astronaut
        🥷 ninja
        🦸 superhero
        🧙 mage wizard
        🤷 shrug
        🤦 facepalm
        🙋 raising_hand
        🙇 bow
        💃 dancer
        🕺 man_dancing
        🏃 runner running
        🚶 walking
        """),
        (.nature, """
        🐶 dog
        🐱 cat
        🐭 mouse
        🦊 fox_face fox
        🐻 bear
        🐼 panda_face
        🐨 koala
        🐯 tiger
        🦁 lion
        🐮 cow
        🐷 pig
        🐸 frog
        🐵 monkey_face
        🐔 chicken
        🐧 penguin
        🐦 bird
        🦉 owl
        🦄 unicorn
        🐝 bee honeybee
        🐛 bug
        🦋 butterfly
        🐌 snail
        🐢 turtle
        🐍 snake
        🦖 t-rex
        🐙 octopus
        🦀 crab
        🐳 whale
        🐬 dolphin
        🦈 shark
        🐘 elephant
        🦒 giraffe
        🐿️ chipmunk
        🦔 hedgehog
        🌵 cactus
        🎄 christmas_tree
        🌲 evergreen_tree
        🌳 deciduous_tree
        🌱 seedling
        🌿 herb
        🍀 four_leaf_clover
        🍁 maple_leaf
        🍂 fallen_leaf
        🌷 tulip
        🌹 rose
        🌻 sunflower
        🌸 cherry_blossom
        💐 bouquet
        🌞 sun_with_face
        🌝 full_moon_with_face
        🌙 crescent_moon
        ⭐ star
        🌟 star2 glowing_star
        ✨ sparkles
        ⚡ zap high_voltage
        🔥 fire flame
        🌈 rainbow
        ☀️ sunny
        ⛅ partly_sunny
        ☁️ cloud
        🌧️ cloud_with_rain
        ⛈️ cloud_with_lightning_and_rain
        ❄️ snowflake
        ☃️ snowman
        🌊 ocean wave_water
        💧 droplet
        """),
        (.food, """
        🍏 green_apple
        🍎 apple
        🍐 pear
        🍊 tangerine orange
        🍋 lemon
        🍌 banana
        🍉 watermelon
        🍇 grapes
        🍓 strawberry
        🫐 blueberries
        🍒 cherries
        🍑 peach
        🥭 mango
        🍍 pineapple
        🥥 coconut
        🥝 kiwi_fruit
        🍅 tomato
        🥑 avocado
        🌶️ hot_pepper
        🌽 corn
        🥕 carrot
        🥐 croissant
        🍞 bread
        🧀 cheese
        🥚 egg
        🥞 pancakes
        🥓 bacon
        🍔 hamburger burger
        🍟 fries
        🍕 pizza
        🌭 hotdog
        🌮 taco
        🌯 burrito
        🍜 ramen
        🍣 sushi
        🍩 doughnut donut
        🍪 cookie
        🎂 birthday cake
        🍰 shortcake
        🧁 cupcake
        🍫 chocolate_bar
        🍿 popcorn
        🍦 icecream
        ☕ coffee
        🍵 tea
        🧋 bubble_tea
        🍺 beer
        🍻 beers
        🥂 clinking_glasses
        🍷 wine_glass
        🍾 champagne
        🧊 ice_cube
        """),
        (.activity, """
        🎉 tada party
        🎊 confetti_ball
        🎈 balloon
        🎁 gift
        🏆 trophy
        🥇 1st_place_medal gold_medal
        🥈 2nd_place_medal
        🥉 3rd_place_medal
        🏅 medal_sports
        ⚽ soccer
        🏀 basketball
        🏈 football
        ⚾ baseball
        🎾 tennis
        🏐 volleyball
        🏓 ping_pong
        🥊 boxing_glove
        ⛳ golf
        🎯 dart bullseye
        🎳 bowling
        🎮 video_game
        🕹️ joystick
        🎲 game_die
        🧩 jigsaw puzzle
        ♟️ chess_pawn
        🎨 art
        🎬 clapper
        🎤 microphone
        🎧 headphones
        🎸 guitar
        🎹 musical_keyboard
        🥁 drum
        🎵 musical_note
        🎶 notes
        """),
        (.travel, """
        🚀 rocket
        🛸 flying_saucer
        ✈️ airplane
        🚁 helicopter
        🚂 steam_locomotive
        🚄 bullettrain_side
        🚗 car red_car
        🚕 taxi
        🚌 bus
        🚲 bike bicycle
        🛴 kick_scooter
        🚦 vertical_traffic_light
        🚧 construction
        ⚓ anchor
        ⛵ sailboat boat
        🚢 ship
        🗺️ world_map
        🧭 compass
        🏔️ mountain_snow
        🌋 volcano
        🏕️ camping
        🏖️ beach_umbrella
        🏝️ desert_island
        🏠 house
        🏢 office
        🏗️ building_construction
        🏭 factory
        🌍 earth_africa globe
        🌎 earth_americas
        🌏 earth_asia
        🌃 night_with_stars
        🌅 sunrise
        """),
        (.objects, """
        💡 bulb idea
        🔦 flashlight
        🕯️ candle
        💻 computer laptop
        🖥️ desktop_computer
        ⌨️ keyboard
        🖱️ computer_mouse
        📱 iphone phone mobile
        ☎️ telephone
        📷 camera
        🎥 movie_camera
        📺 tv
        ⏰ alarm_clock
        ⏳ hourglass_flowing_sand
        ⌛ hourglass
        📅 date calendar
        📆 calendar_tearoff
        🗓️ spiral_calendar
        📌 pushpin pin
        📍 round_pushpin
        📎 paperclip
        🖇️ paperclips
        📏 straight_ruler
        ✂️ scissors
        🗂️ card_index_dividers
        📁 file_folder
        📂 open_file_folder
        📄 page_facing_up
        📝 memo pencil
        ✏️ pencil2
        🖊️ pen
        📚 books
        📖 book open_book
        🔖 bookmark
        🏷️ label
        📦 package box
        📮 postbox
        📧 email e-mail
        📨 incoming_envelope
        ✉️ envelope
        📣 mega megaphone
        📢 loudspeaker
        🔔 bell
        🔕 no_bell
        🔒 lock
        🔓 unlock
        🔑 key
        🔨 hammer
        🛠️ hammer_and_wrench tools
        🔧 wrench
        🔩 nut_and_bolt
        ⚙️ gear
        🧰 toolbox
        🧲 magnet
        🧪 test_tube
        🔬 microscope
        🔭 telescope
        💊 pill
        💰 moneybag
        💸 money_with_wings
        💳 credit_card
        💎 gem
        🧾 receipt
        📈 chart_with_upwards_trend chart_up
        📉 chart_with_downwards_trend chart_down
        📊 bar_chart
        🗑️ wastebasket trash
        🧹 broom
        🪄 magic_wand
        🧯 fire_extinguisher
        🛎️ bellhop_bell
        ⚖️ balance_scale
        🔗 link
        ⛓️ chains
        🧱 bricks
        🪵 wood
        """),
        (.symbols, """
        ❤️ heart red_heart
        🧡 orange_heart
        💛 yellow_heart
        💚 green_heart
        💙 blue_heart
        💜 purple_heart
        🖤 black_heart
        🤍 white_heart
        💔 broken_heart
        💕 two_hearts
        💯 100 hundred
        💢 anger
        💥 boom collision
        💫 dizzy
        💬 speech_balloon
        💭 thought_balloon
        💤 zzz
        ✅ white_check_mark check
        ☑️ ballot_box_with_check
        ✔️ heavy_check_mark
        ❌ x cross_mark
        ❎ negative_squared_cross_mark
        ➕ heavy_plus_sign plus
        ➖ heavy_minus_sign minus
        ❓ question
        ❔ grey_question
        ❗ exclamation heavy_exclamation_mark
        ‼️ bangbang
        ⚠️ warning
        🚫 no_entry_sign
        ⛔ no_entry
        🛑 stop_sign
        ♻️ recycle
        🔁 repeat
        🔄 arrows_counterclockwise
        ⬆️ arrow_up
        ⬇️ arrow_down
        ⬅️ arrow_left
        ➡️ arrow_right
        ↩️ leftwards_arrow_with_hook
        🔝 top
        🆕 new
        🆗 ok
        🆒 cool_button
        🆙 up
        🆘 sos
        ℹ️ information_source info
        🔴 red_circle
        🟠 orange_circle
        🟡 yellow_circle
        🟢 green_circle
        🔵 large_blue_circle blue_circle
        🟣 purple_circle
        ⚫ black_circle
        ⚪ white_circle
        🟥 red_square
        🟩 green_square
        🟦 blue_square
        🔺 small_red_triangle
        🔻 small_red_triangle_down
        🏁 checkered_flag
        🚩 triangular_flag_on_post red_flag
        🏳️ white_flag
        🏴 black_flag
        🎌 crossed_flags
        """),
    ]

    /// Every entry, in picker order.
    public static let all: [Entry] = table.flatMap { cat, block in
        block.split(separator: "\n").compactMap { line -> Entry? in
            let parts = line.split(separator: " ").map(String.init)
            guard parts.count >= 2 else { return nil }
            return Entry(emoji: parts[0], names: Array(parts.dropFirst()), category: cat)
        }
    }

    private static let byName: [String: String] = {
        var out: [String: String] = [:]
        for e in all { for n in e.names where out[n] == nil { out[n] = e.emoji } }
        return out
    }()

    /// The Unicode emoji a name stands for (`"tada"`, `":tada:"`), or nil.
    public static func emoji(named raw: String) -> String? {
        byName[raw.trimmingCharacters(in: CharacterSet(charactersIn: ":")).lowercased()]
    }

    /// The primary name of an emoji (`"🎉"` → `"tada"`).
    public static func name(of emoji: String) -> String? {
        all.first { $0.emoji == emoji }?.names.first
    }

    /// Whether `s` is one emoji (any Unicode one, with skin tones, flags or joiners): one
    /// grapheme that renders as an emoji.
    public static func isEmoji(_ s: String) -> Bool {
        guard s.count == 1, let c = s.first else { return false }
        return c.unicodeScalars.contains { $0.properties.isEmojiPresentation || ($0.properties.isEmoji && $0.value > 0xFF) }
            || c.unicodeScalars.contains { $0.value == 0xFE0F }
    }

    /// Unicode entries whose names match `query`: names starting with it first, then names
    /// containing it; an empty query lists everything.
    public static func search(_ query: String) -> [Entry] {
        let q = query.trimmingCharacters(in: CharacterSet(charactersIn: ": ")).lowercased()
        guard !q.isEmpty else { return all }
        let prefix = all.filter { $0.names.contains { $0.hasPrefix(q) } }
        let inside = all.filter { e in !prefix.contains(e) && e.names.contains { $0.contains(q) } }
        return prefix + inside
    }
}

/// `:shortcode:` completion in the Markdown editor.
public enum EmojiShortcodes {
    /// The shortcode being typed before the caret: `:` then at least two of a-z 0-9 _ + -, with
    /// the colon at the start or after a space or punctuation (so "10:30" or "http://x" never
    /// open it). `range` covers the colon and the name.
    public static func query(_ text: String, caret: Int) -> (range: NSRange, query: String)? {
        let ns = text as NSString
        guard caret > 0, caret <= ns.length else { return nil }
        var i = caret - 1
        var name = ""
        while i >= 0 {
            let ch = ns.character(at: i)
            guard let scalar = Unicode.Scalar(ch) else { return nil }
            let c = Character(scalar)
            if c == ":" { break }
            guard c.isASCII, c.isLetter || c.isNumber || "_+-".contains(c) else { return nil }
            name.insert(c, at: name.startIndex)
            i -= 1
            if name.count > 32 { return nil }
        }
        guard i >= 0, name.count >= 2 else { return nil }
        // Inside `code` or a fenced block a colon is just a colon.
        if MarkdownCode.isCode(text, at: i) { return nil }
        if i > 0 {
            let before = ns.character(at: i - 1)
            if let s = Unicode.Scalar(before), Character(s).isLetter || Character(s).isNumber || s == ":" || s == "/" { return nil }
        }
        return (NSRange(location: i, length: caret - i), name.lowercased())
    }

    /// The text with `range` (a typed `:name`) replaced by `value` and a space, and where the
    /// caret goes.
    public static func insert(_ value: String, in text: String, range: NSRange) -> (text: String, caret: Int) {
        let ns = text as NSString
        let insert = value + " "
        let out = ns.replacingCharacters(in: range, with: insert)
        return (out, range.location + (insert as NSString).length)
    }

    /// A complete `:name:` just typed before the caret that names a Unicode emoji: its range and
    /// the emoji. Custom emoji stay as `:name:` text.
    public static func completed(_ text: String, caret: Int) -> (range: NSRange, emoji: String)? {
        let ns = text as NSString
        guard caret >= 4, caret <= ns.length, ns.character(at: caret - 1) == 0x3A else { return nil }
        guard let q = query(String(ns.substring(to: caret - 1)), caret: caret - 1), let e = EmojiCatalog.emoji(named: q.query) else { return nil }
        return (NSRange(location: q.range.location, length: q.range.length + 1), e)
    }
}

// MARK: - Code in Markdown

/// Where Markdown text is code: fenced blocks (``` or ~~~, to the closing fence or the end)
/// and inline `code` spans. Shortcodes are literal there.
public enum MarkdownCode {
    /// The code ranges in `text`. With `openSpansRunToLineEnd`, a backtick still waiting for
    /// its partner counts as code to the end of its line (what is being typed).
    public static func ranges(in text: String, openSpansRunToLineEnd: Bool = false) -> [NSRange] {
        let ns = text as NSString
        var out: [NSRange] = []
        var fenceStart: Int?
        var loc = 0
        while loc < ns.length {
            let line = ns.lineRange(for: NSRange(location: loc, length: 0))
            let s = ns.substring(with: line)
            let trimmed = s.drop { $0 == " " }
            let isFence = s.count - trimmed.count <= 3 && (trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~"))
            if let start = fenceStart {
                if isFence { out.append(NSRange(location: start, length: NSMaxRange(line) - start)); fenceStart = nil }
            } else if isFence {
                fenceStart = line.location
            } else {
                var open: Int?
                for i in line.location..<NSMaxRange(line) where ns.character(at: i) == 0x60 {
                    if let o = open { out.append(NSRange(location: o, length: i - o + 1)); open = nil } else { open = i }
                }
                if let o = open, openSpansRunToLineEnd { out.append(NSRange(location: o, length: NSMaxRange(line) - o)) }
            }
            loc = NSMaxRange(line)
        }
        if let start = fenceStart { out.append(NSRange(location: start, length: ns.length - start)) }
        return out
    }

    /// Whether the character at `location` is code (an unclosed backtick counts, as while typing).
    public static func isCode(_ text: String, at location: Int) -> Bool {
        ranges(in: text, openSpansRunToLineEnd: true).contains { NSLocationInRange(location, $0) }
    }
}

// MARK: - Custom emoji in text

/// A workspace emoji written `:name:` in Markdown, shown as its image.
public struct CustomEmojiSpan: Equatable, Sendable {
    public var range: NSRange
    public var name: String
    public var url: String
}

public enum CustomEmojiSpans {
    /// The `:name:` spans in `text` whose name is a workspace emoji (`url(name)` gives its
    /// image), outside code and not glued to letters or digits ("10:30:45" stays text).
    /// An unknown name stays text.
    public static func find(in text: String, url: (String) -> String?) -> [CustomEmojiSpan] {
        guard text.contains(":") else { return [] }
        let ns = text as NSString
        let code = MarkdownCode.ranges(in: text)
        var out: [CustomEmojiSpan] = []
        for m in pattern.matches(in: text, range: NSRange(location: 0, length: ns.length)) {
            let r = m.range
            if r.location > 0, let s = Unicode.Scalar(ns.character(at: r.location - 1)), CharacterSet.alphanumerics.contains(s) { continue }
            if NSMaxRange(r) < ns.length, let s = Unicode.Scalar(ns.character(at: NSMaxRange(r))), CharacterSet.alphanumerics.contains(s) { continue }
            if code.contains(where: { NSIntersectionRange($0, r).length > 0 }) { continue }
            let name = ns.substring(with: m.range(at: 1)).lowercased()
            guard let u = url(name) else { continue }
            out.append(CustomEmojiSpan(range: r, name: name, url: u))
        }
        return out
    }

    nonisolated(unsafe) private static let pattern = try! NSRegularExpression(pattern: #":([A-Za-z0-9_+\-]{1,64}):"#)
}
