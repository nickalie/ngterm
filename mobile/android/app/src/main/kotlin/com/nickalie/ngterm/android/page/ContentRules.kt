package com.nickalie.ngterm.android.page

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.util.regex.PatternSyntaxException

/** The core's content rules, which are WebKit's: Android's web view has none, so the app reads them itself. */
internal class ContentRules private constructor(
    private val rules: List<Rule>,
) {
    private class Rule(
        val filter: Regex,
        val blocks: Boolean,
    )

    /** Whether the page must not reach [address]: a later rule wins over an earlier one. */
    fun blocks(address: String): Boolean = rules.lastOrNull { it.filter.containsMatchIn(address) }?.blocks == true

    companion object {
        /** The rules in [json], or `null` when it holds one that this class cannot keep. */
        fun of(json: String): ContentRules? =
            try {
                val list = JSONArray(json)
                ContentRules((0 until list.length()).map { rule(list.getJSONObject(it)) })
            } catch (_: JSONException) {
                null
            } catch (_: PatternSyntaxException) {
                null
            }

        private fun rule(json: JSONObject): Rule {
            val trigger = json.getJSONObject("trigger").only("url-filter")
            val blocks =
                when (json.getJSONObject("action").only("type")) {
                    "block" -> true
                    "ignore-previous-rules" -> false
                    else -> throw JSONException("an unknown action")
                }
            return Rule(Regex(trigger, RegexOption.IGNORE_CASE), blocks)
        }

        // the text of the one key: another key would narrow the rule in a way that is unknown here
        private fun JSONObject.only(key: String): String {
            if (length() != 1) throw JSONException("an unknown key")
            return getString(key)
        }
    }
}
