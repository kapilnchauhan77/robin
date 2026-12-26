import Foundation

// How long a sentence waits for more before it is sent (`speech_pause_ms`, Ears.quietMs). Pure: no microphone, no clock.

extension Tests {
    static func pauseTests() {
        thePauseSettingSetsTheWaitOfPlainSentences()
        everyKindOfSentenceKeepsItsOwnFloor()
        aWordThatNeedsMoreAddsToTheWait()
        theWaitIsNeverOver2Seconds()
        theBenchOverridesStillWin()
        recordedSentencesAreSplitOnlyByAPauseLongEnough()
    }

    private static func ms(_ text: String, _ setting: Double? = nil) -> Double { Ears.quietMs(text, setting: setting) }

    static func thePauseSettingSetsTheWaitOfPlainSentences() {
        check(ms("Robin make a new note that says milk") == 700, "a task waits 700 ms without a setting")
        check(ms("Robin make a new note that says milk", 700) == 700, "and with the default")
        check(ms("Robin make a new note that says milk", 1000) == 1000, "a task waits what the setting says")
        check(ms("lovely weather", 1250) == 1250, "so does any other sentence")
        check(ms("Robin make a new note that says milk", 400) == 400, "400 ms is the shortest")
        check(ms("Robin make a new note that says milk", 100) == 400, "a setting under 400 ms is read as 400")
        check(ms("Robin make a new note that says milk", -5) == 400, "a negative one too")
        check(ms("Robin make a new note that says milk", 9000) == 2000, "and one over 2000 ms as 2000")
    }

    static func everyKindOfSentenceKeepsItsOwnFloor() {
        // An exact "open X" keeps 400 ms, whatever the setting.
        for s in [400.0, 700, 1500, 2000] { check(ms("Robin open Notes", s) == 400, "an exact open waits 400 ms at \(Int(s))") }
        // Quit and close wait for the larger of 700 ms and the setting.
        check(ms("Robin quit Mail", 400) == 700 && ms("Robin quit Mail") == 700, "a quit waits 700 ms at the shortest setting")
        check(ms("Robin close Mail", 1500) == 1500, "a close waits for a longer setting")
        // A question: the larger of 900 ms and the setting.
        check(ms("Robin where is the export button", 400) == 900 && ms("Robin where is the export button") == 900, "a question waits 900 ms")
        check(ms("Robin where is the export button", 1600) == 1600, "or the setting when it is longer")
        // The name alone: the command follows a short pause.
        check(ms("Robin") == 1000 && ms("Okay Robin", 400) == 1000, "the name alone waits 1000 ms")
        check(ms("Robin", 1800) == 1800, "or the setting when it is longer")
    }

    static func aWordThatNeedsMoreAddsToTheWait() {
        for w in ["and", "to", "the", "with", "that", "my"] {
            check(ms("Robin write to Sam \(w)") == 1300, "'\(w)' at the end adds 600 ms to a task")
        }
        check(ms("Robin write to Sam and", 1000) == 1600, "the setting counts first")
        check(ms("Robin write to Sam please") == 700 && ms("Robin write to Sam today") == 700, "another last word adds nothing")
        check(ms("Robin open Notes and") == 1000, "an open that is not finished waits too")
        check(ms("Robin quit Mail and") == 1300, "a quit as well")
        check(ms("Robin where is the") == 1500, "a question as well")
        check(ms("Robin") == 1000 && ms("Robin, and") == 1300, "only the bare name is exempt")
        check(ms("Robin write to Sam AND") == 1300, "case does not matter")
        check(ms("Robin write to Sam, and") == 1300, "nor does a comma")
    }

    static func theWaitIsNeverOver2Seconds() {
        check(ms("Robin write to Sam and", 1700) == 2000, "setting and word together stop at 2 s")
        check(ms("Robin write to Sam and", 2000) == 2000, "also at the longest setting")
        check(ms("Robin quit Mail and", 2000) == 2000 && ms("Robin where is the", 2000) == 2000, "for a quit and a question too")
        check(ms("Robin", 2000) == 2000, "and for the name alone")
        let words = ["Robin", "Robin open Notes", "Robin quit Mail", "Robin where is the", "lovely weather and"]
        for s in stride(from: -100.0, through: 3000, by: 50) { for t in words { check(ms(t, s) <= 2000 && ms(t, s) >= 400, "\(t) at \(Int(s)) stays between 400 and 2000 ms") } }
    }

    static func theBenchOverridesStillWin() {
        check(Ears.quietMs("Robin make a note", setting: 1500, plain: 600) == 600, "ROBIN_FINALIZE_MS replaces the setting")
        check(Ears.quietMs("Robin quit Mail", setting: 1500, quit: 300) == 1500, "a quit override never waits less than the setting")
        check(Ears.quietMs("Robin open Notes", setting: 900, command: 250) == 250, "so does the open override")
    }

    /// evals/voice/pauses.json: the 32 sentences cut by a pause. Run from the repository root (scripts/test-swift.sh does).
    static func recordedSentencesAreSplitOnlyByAPauseLongEnough() {
        guard let data = FileManager.default.contents(atPath: "evals/voice/pauses.json"),
              let rows = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else { check(false, "evals/voice/pauses.json is read"); return }
        check(rows.count == 32, "there are 32 sentences")
        var split = 0, kept = 0
        for r in rows {
            guard let first = r["first"] as? String, let own = r["gap_ms"] as? Double, let dangling = r["dangling"] as? Bool else { check(false, "a row is complete"); continue }
            let wait = ms(first)
            check((wait > 700) == dangling, "'\(first)' waits longer than 700 ms only when it ends in a word that needs more (\(Int(wait)) ms)")
            for gap in [own, 700, 800] {
                if gap >= wait { split += 1 } else { kept += 1 }
                if dangling { check(gap >= 800 ? 800 < wait : true, "'\(first)' is not cut by 800 ms") }
            }
        }
        check(split > 0 && kept > 0, "some pauses cut a sentence (\(split)) and some do not (\(kept))")
    }
}
