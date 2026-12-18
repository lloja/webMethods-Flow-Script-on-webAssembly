//! Pure `pub.*` services. Each service reads its inputs from the pipeline and writes its
//! outputs into the same pipeline, like the real Integration Server services.

use serde_json::{json, Value};

use crate::decimal::{Dec, Mode};
use crate::error::FlowError;
use crate::value::{java_double_string, parse_num, to_text};
use crate::{collections, datetime, hash, host, iostreams, javatime, pipeline, textutil, xml};

pub const SUPPORTED: &[&str] = &[
    "pub.string:concat",
    "pub.string:length",
    "pub.string:toUpper",
    "pub.string:toLower",
    "pub.string:trim",
    "pub.string:substring",
    "pub.string:indexOf",
    "pub.string:replace",
    "pub.string:padLeft",
    "pub.string:padRight",
    "pub.string:compareStrings",
    "pub.string:isNullOrBlank",
    "pub.string:isNullEmptyOrWhitespace",
    "pub.string:isNumber",
    "pub.string:tokenize",
    "pub.string:makeString",
    "pub.string:isAlphanumeric",
    "pub.string:URLEncode",
    "pub.string:URLDecode",
    "pub.string:HTMLEncode",
    "pub.string:HTMLDecode",
    "pub.string:base64Encode",
    "pub.string:base64Decode",
    "pub.string:bytesToString",
    "pub.string:stringToBytes",
    "pub.string:messageFormat",
    "pub.string:numericFormat",
    "pub.string:substitutePipelineVariables",
    "pub.string:objectToString",
    "pub.string:isDate",
    "pub.string:lookupDictionary",
    "pub.string:lookupTable",
    "pub.math:addInts",
    "pub.math:subtractInts",
    "pub.math:multiplyInts",
    "pub.math:divideInts",
    "pub.math:addFloats",
    "pub.math:subtractFloats",
    "pub.math:multiplyFloats",
    "pub.math:divideFloats",
    "pub.math:addObjects",
    "pub.math:subtractObjects",
    "pub.math:multiplyObjects",
    "pub.math:divideObjects",
    "pub.math:absoluteValue",
    "pub.math:max",
    "pub.math:min",
    "pub.math:addIntList",
    "pub.math:addFloatList",
    "pub.math:multiplyIntList",
    "pub.math:multiplyFloatList",
    "pub.math:roundNumber",
    "pub.math:toNumber",
    "pub.math:randomDouble",
    "pub.list:addItemToVector",
    "pub.list:appendToStringList",
    "pub.list:sizeOfList",
    "pub.list:addToList",
    "pub.list:appendToDocumentList",
    "pub.list:stringListToDocumentList",
    "pub.list:listToArray",
    "pub.list:vectorToArray",
    "pub.io:stringToStream",
    "pub.io:bytesToStream",
    "pub.io:streamToBytes",
    "pub.io:streamToString",
    "pub.io:createByteArray",
    "pub.io:stringToReader",
    "pub.io:streamToReader",
    "pub.io:readerToString",
    "pub.io:read",
    "pub.io:readAsString",
    "pub.io:skip",
    "pub.io:mark",
    "pub.io:reset",
    "pub.io:markSupported",
    "pub.io:close",
    "pub.utils:deepClone",
    "pub.utils:generateUUID",
    "pub.flow:getLastError",
    "pub.flow:getLastFailureCaught",
    "pub.flow:debugLog",
    "pub.flow:clearPipeline",
    "pub.flow:savePipeline",
    "pub.flow:restorePipeline",
    "pub.flow:tracePipeline",
    "pub.flow:getCallingService",
    "pub.flow:invokeService",
    "pub.flow:getRetryCount",
    "pub.flow:throwExceptionForRetry",
    "pub.flow:getCallerIdentity",
    "pub.flow:getSession",
    "pub.flow:getTransportInfo",
    "pub.flow:setActivityLog",
    "pub.flow:setCustomContextID",
    "pub.flow:setCustomTransactionId",
    "pub.flow:setCustomTransactionIds",
    "pub.flow:setHTTPResponse",
    "pub.flow:setResponse",
    "pub.flow:setResponse2",
    "pub.flow:setResponseCode",
    "pub.flow:setResponseHeader",
    "pub.flow:setResponseHeaders",
    "pub.json:documentToJSONString",
    "pub.json:jsonStringToDocument",
    "pub.json:documentToJSON",
    "pub.json:jsonStreamToDocument",
    "pub.json:jsonToDocument",
    "pub.json:getArrayIterator",
    "pub.json:getNextBatch",
    "pub.json:closeArrayIterator",
    "pub.json.schema:validate",
    "pub.xml:xmlStringToXMLNode",
    "pub.xml:xmlStringToEnhancedXMLNode",
    "pub.xml:xmlNodeToDocument",
    "pub.xml:documentToXMLString",
    "pub.xml:freeXMLNode",
    "pub.xml:getXMLNodeType",
    "pub.xmldata:getAttributes",
    "pub.xmldata:setAttribute",
    "pub.xmldata:getInstanceTag",
    "pub.xmldata:setInstanceTag",
    "pub.xmldata:setNamespaceTag",
    "pub.xmldata:getNamespaceTags",
    "pub.xmldata:xmlDataToXMLString",
    "pub.mime:createMimeData",
    "pub.mime:addMimeHeader",
    "pub.mime:addBodyPart",
    "pub.mime:getMimeHeader",
    "pub.mime:getNumParts",
    "pub.mime:getContentType",
    "pub.mime:getPrimaryContentType",
    "pub.mime:getSubContentType",
    "pub.mime:getBodyPartContent",
    "pub.mime:getBodyPartHeader",
    "pub.mime:getEnvelopeStream",
    "pub.mime:mergeHeaderAndBody",
    "pub.mime:releaseBodyPartReferenceInTSpace",
    "pub.date:getCurrentDate",
    "pub.date:getCurrentDateString",
    "pub.date:formatDate",
    "pub.date:stringToDate",
    "pub.date:dateBuild",
    "pub.date:dateTimeBuild",
    "pub.date:dateTimeFormat",
    "pub.date:incrementDate",
    "pub.date:calculateDateDifference",
    "pub.date:compareDates",
    "pub.date:getWorkingDays",
    "pub.date:currentNanoTime",
    "pub.date:elapsedNanoTime",
    "pub.datetime:build",
    "pub.datetime:increment",
    "pub.hashtable:createHashtable",
    "pub.hashtable:put",
    "pub.hashtable:get",
    "pub.hashtable:containsKey",
    "pub.hashtable:remove",
    "pub.hashtable:size",
    "pub.hashtable:listKeys",
    "pub.document:documentToDocumentList",
    "pub.document:documentListToDocument",
    "pub.document:insertDocument",
    "pub.document:deleteDocuments",
    "pub.document:sortDocuments",
    "pub.document:searchDocuments",
    "pub.document:groupDocuments",
    "pub.document:documentToXMLValues",
    "pub.document:XMLValuesToDocument",
    "pub.document:documentToBytes",
    "pub.document:bytesToDocument",
    "pub.storage:registerStore",
    "pub.storage:put",
    "pub.storage:add",
    "pub.storage:get",
    "pub.storage:remove",
    "pub.storage:keys",
    "pub.storage:deleteStore",
    "pub.storage:closeStore",
    "pub.storage:lock",
    "pub.storage:unlock",
    "pub.storage:listLocks",
    "pub.storage:releaseLocks",
    "pub.storage:startup",
    "pub.storage:shutdown",
    "pub.synchronization.xref:createXReference",
    "pub.synchronization.xref:insertXReference",
    "pub.synchronization.xref:getCanonicalKey",
    "pub.synchronization.xref:getNativeId",
    "pub.synchronization.xref:deleteXReference",
    "pub.synchronization.xref:deleteByObjectId",
    "pub.synchronization.latch:closeLatch",
    "pub.synchronization.latch:openLatch",
    "pub.synchronization.latch:isLatchClosed",
    "pub.cache:containsKey",
    "pub.cache:get",
    "pub.cache:getAll",
    "pub.cache:getKeys",
    "pub.cache:put",
    "pub.cache:putAll",
    "pub.cache:remove",
    "pub.cache:removeAll",
    "pub.cache.admin:clearAllCaches",
    "pub.cache.admin:clearCache",
    "pub.cache.admin:disableCache",
    "pub.cache.admin:enableCache",
    "pub.cache.admin:evictExpiredElements",
    "pub.cache.admin:isCacheDisabled",
    "pub.cache.atomic:putIfAbsent",
    "pub.cache.atomic:remove",
    "pub.cache.atomic:replace",
    "pub.cache.atomic:replaceIfKeyExists",
    "pub.cache.bulk:isClusterBulkLoadEnabled",
    "pub.cache.bulk:isNodeBulkLoadEnabled",
    "pub.cache.bulk:setNodeBulkLoadEnabled",
    "pub.cache.bulk:waitUntilClusterBulkLoadComplete",
    "pub.cache.lock:acquireLock",
    "pub.cache.lock:isLockedByCurrentThread",
    "pub.cache.lock:releaseLock",
    "pub.compress:compressData",
    "pub.compress:decompressData",
    "pub.security:generateHashValue",
    "pub.security:generateSalt",
    "pub.security.util:convertSecureString",
    "pub.security.util:createMessageDigest",
    "pub.security.util:createSecureString",
    "pub.security.util:destroySecureString",
    "pub.client:http",
    "pub.client:smtp",
    "pub.client:ftp",
    "pub.client:restClient",
    "pub.client.ftp:append",
    "pub.client.ftp:cd",
    "pub.client.ftp:cdls",
    "pub.client.ftp:delete",
    "pub.client.ftp:dir",
    "pub.client.ftp:get",
    "pub.client.ftp:login",
    "pub.client.ftp:logout",
    "pub.client.ftp:ls",
    "pub.client.ftp:mdelete",
    "pub.client.ftp:mget",
    "pub.client.ftp:mput",
    "pub.client.ftp:put",
    "pub.client.ftp:quote",
    "pub.client.ftp:rename",
    "pub.client.ftp:sessioninfo",
    "pub.client.ldap:add",
    "pub.client.ldap:bind",
    "pub.client.ldap:compare",
    "pub.client.ldap:delete",
    "pub.client.ldap:modify",
    "pub.client.ldap:rename",
    "pub.client.ldap:search",
    "pub.client.oauth:getExternalAccessToken",
    "pub.file:bytesToFile",
    "pub.file:checkFileExistence",
    "pub.file:copyFile",
    "pub.file:deleteFile",
    "pub.file:getFile",
    "pub.file:getFileProperties",
    "pub.file:listFiles",
    "pub.file:moveFile",
    "pub.file:readerToFile",
    "pub.file:streamToFile",
    "pub.file:stringToFile",
    "pub.report:runStringTemplate",
    "pub.report:runStringTemplateOnPipe",
];

pub(crate) type Res = Result<(), FlowError>;

/// Runs a service. Returns `None` when the service is not part of the supported subset.
pub fn call(
    name: &str,
    pipe: &mut Value,
    last_error: Option<&FlowError>,
    logs: &mut Vec<String>,
) -> Option<Res> {
    if !SUPPORTED.contains(&name) {
        return None;
    }
    Some(dispatch(name, pipe, last_error, logs))
}

fn dispatch(
    name: &str,
    p: &mut Value,
    last_error: Option<&FlowError>,
    logs: &mut Vec<String>,
) -> Res {
    match name {
        // ----- pub.string ------------------------------------------------------------------
        "pub.string:concat" => {
            let (a, b) = (opt(p, "inString1"), opt(p, "inString2"));
            let v = if a.is_none() && b.is_none() {
                Value::Null
            } else {
                Value::String(a.unwrap_or_default() + &b.unwrap_or_default())
            };
            set(p, "value", v)
        }
        // Java `String.length()` counts UTF-16 units; with `encoding` it counts bytes.
        "pub.string:length" => {
            let n = match opt(p, "inString") {
                None => Value::Null,
                Some(t) => {
                    let n = match opt(p, "encoding").filter(|e| !e.trim().is_empty()) {
                        Some(e) => textutil::encode_text(&t, &e)?.len(),
                        None => t.encode_utf16().count(),
                    };
                    Value::String(n.to_string())
                }
            };
            set(p, "value", n)
        }
        "pub.string:toUpper" => map_in(p, |t| Some(t.to_uppercase())),
        "pub.string:toLower" => map_in(p, |t| Some(t.to_lowercase())),
        // `type` is ignored: both ends are always trimmed.
        "pub.string:trim" => map_in(p, |t| Some(t.trim_matches(|c| c <= ' ').to_string())),
        "pub.string:substring" => {
            let Some(input) = opt(p, "inString") else {
                return set(p, "value", Value::Null);
            };
            let chars: Vec<char> = input.chars().collect();
            let begin = index(p, "beginIndex")?.unwrap_or(0);
            let end = index(p, "endIndex")?
                .unwrap_or(chars.len())
                .min(chars.len());
            if begin > end {
                return Err(FlowError::service(format!(
                    "String index out of range: begin {begin}, end {end}, length {}",
                    chars.len()
                )));
            }
            let v: String = chars[begin..end].iter().collect();
            out(p, "value", v)
        }
        "pub.string:indexOf" => {
            let from = from_index(p)?;
            let hay: Vec<char> = opt(p, "inString").unwrap_or_default().chars().collect();
            let needle: Vec<char> = opt(p, "subString").unwrap_or_default().chars().collect();
            if hay.is_empty() || needle.is_empty() {
                return set(p, "value", Value::Null);
            }
            let found = (from..=hay.len())
                .find(|&i| hay[i..].starts_with(&needle))
                .map(|i| i as i64)
                .unwrap_or(-1);
            out(p, "value", found.to_string())
        }
        "pub.string:replace" => {
            let Some(input) = opt(p, "inString") else {
                return set(p, "value", Value::Null);
            };
            let search = s(p, "searchString");
            let v = if flag(p, "useRegex") {
                regex_replace(&input, &search, &s(p, "replaceString"))?
            } else if search.is_empty() {
                input
            } else {
                let with = s(p, "replaceString");
                // Every match grows the text by up to `with.len()`, so a big input with a big
                // replacement can ask for gigabytes. Check before building it.
                let matches = input.matches(&search).count();
                let size =
                    (input.len() + matches * with.len()).saturating_sub(matches * search.len());
                check_generated_size(size)?;
                input.replace(&search, &with)
            };
            out(p, "value", v)
        }
        "pub.string:padLeft" => pad(p, true),
        "pub.string:padRight" => pad(p, false),
        "pub.string:compareStrings" => {
            let a = p.get("inString1").filter(|v| !v.is_null()).map(to_text);
            let b = p.get("inString2").filter(|v| !v.is_null()).map(to_text);
            out(p, "isEqual", (a == b).to_string())
        }
        "pub.string:isNullOrBlank" => {
            let blank = input_or_absent(p)?.is_none_or(|t| t.is_empty());
            // The server names the output `isNullOrBlank`; the catalog has a typo (`isNullorBlank`).
            out(p, "isNullOrBlank", blank.to_string())?;
            out(p, "isNullorBlank", blank.to_string())
        }
        "pub.string:isNullEmptyOrWhitespace" => {
            let blank = input_or_absent(p)?.is_none_or(|t| t.chars().all(|c| c <= ' '));
            out(p, "isNullEmptyOrWhitespace", blank.to_string())
        }
        "pub.string:isNumber" => {
            let ok = is_java_double(&s(p, "inString"));
            out(p, "isNumber", ok.to_string())
        }
        "pub.string:tokenize" => {
            let Some(input) = opt(p, "inString") else {
                return Err(FlowError::service(
                    "[ISS.0086.9249] Missing Parameter: inString",
                ));
            };
            let mut delim = s(p, "delim");
            if delim.is_empty() {
                delim = " \t\n\r\u{c}".to_string();
            }
            let pieces: Vec<String> = if flag(p, "useRegex") {
                regex_split(&input, &delim)?
            } else {
                input
                    .split(|c| delim.contains(c))
                    .map(str::to_string)
                    .collect()
            };
            let tokens: Vec<Value> = pieces
                .into_iter()
                .filter(|t| !t.is_empty())
                .map(Value::String)
                .collect();
            set(p, "valueList", Value::Array(tokens))
        }
        "pub.string:makeString" => {
            if opt_is_null(p, "elementList") {
                return set(p, "value", Value::Null);
            }
            let sep = s(p, "separator");
            let parts: Vec<String> = list(p, "elementList")
                .iter()
                .filter(|v| !v.is_null())
                .map(to_text)
                .collect();
            out(p, "value", parts.join(&sep))
        }

        "pub.string:isAlphanumeric" => {
            let t = s(p, "inString");
            let ok = !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric());
            out(p, "isAlphanumeric", ok.to_string())
        }
        "pub.string:URLEncode" => map_in(p, |t| Some(textutil::url_encode(t))),
        "pub.string:URLDecode" => map_in(p, textutil::url_decode),
        "pub.string:HTMLEncode" => map_in(p, |t| Some(textutil::html_encode(t))),
        "pub.string:HTMLDecode" => map_in(p, |t| Some(textutil::html_decode(t))),
        "pub.string:base64Encode" => {
            let bytes = match p.get("bytes") {
                Some(Value::String(t)) => textutil::encode_text(t, &s(p, "encoding"))?,
                Some(other) => textutil::value_to_bytes(other)?,
                None => Vec::new(),
            };
            let v = textutil::base64_encode(&bytes, flag(p, "useNewLine"));
            out(p, "value", v)
        }
        "pub.string:base64Decode" => {
            let Some(input) = opt(p, "string") else {
                return Err(FlowError::service(
                    "[ISS.0086.9063] Missing Parameter: string",
                ));
            };
            // An empty string gives no `value` at all.
            if input.is_empty() {
                return Ok(());
            }
            let bytes = textutil::base64_decode(&input);
            let v = textutil::decode_bytes(&bytes, &s(p, "encoding"))?;
            out(p, "value", v)
        }
        "pub.string:bytesToString" => {
            let bytes = textutil::value_to_bytes(p.get("bytes").unwrap_or(&Value::Null))?;
            let v = textutil::decode_bytes(&bytes, &s(p, "encoding"))?;
            out(p, "string", v)
        }
        "pub.string:stringToBytes" => {
            let bytes = textutil::encode_text(&s(p, "string"), &s(p, "encoding"))?;
            set(p, "bytes", textutil::bytes_to_value(&bytes))
        }
        "pub.string:messageFormat" => {
            let Some(pattern) = opt(p, "pattern") else {
                return set(p, "value", Value::Null);
            };
            let args: Vec<String> = list(p, "argumentList").iter().map(to_text).collect();
            let v = textutil::message_format(&pattern, &args)?;
            out(p, "value", v)
        }
        "pub.string:numericFormat" => {
            let v = textutil::numeric_format(&s(p, "num"), &s(p, "pattern"))?;
            out(p, "value", v)
        }
        "pub.string:substitutePipelineVariables" => {
            // `\%` is an escaped percent sign: substitute each piece, then join with `%`.
            let v = s(p, "inString")
                .split("\\%")
                .map(|piece| pipeline::substitute(piece, p))
                .collect::<Vec<_>>()
                .join("%");
            out(p, "value", v)
        }
        "pub.string:objectToString" => {
            let v = p.get("object").map(to_text).unwrap_or_default();
            out(p, "string", v)
        }
        "pub.string:isDate" => {
            let ok = datetime::is_date(&s(p, "inString"), &s(p, "pattern"))?;
            out(p, "isDate", ok.to_string())
        }
        "pub.string:lookupDictionary" => {
            let found = match p.get("hashtable") {
                Some(Value::Object(t)) => t.get(&s(p, "key")).cloned().unwrap_or(Value::Null),
                _ => return Err(FlowError::service("hashtable is required")),
            };
            let v = if found.is_null() {
                found
            } else {
                Value::String(to_text(&found))
            };
            set(p, "value", v)
        }
        "pub.string:lookupTable" => {
            let rows = match p.get("lookupTable") {
                Some(Value::Array(a)) => a.clone(),
                _ => return Err(FlowError::service("lookupTable must be a list of rows")),
            };
            let key_col = index(p, "keyColumnIndex")?.unwrap_or(0);
            let value_col = index(p, "valueColumnIndex")?.unwrap_or(1);
            let (key, ignore_case, use_regex) =
                (s(p, "key"), flag(p, "ignoreCase"), flag(p, "useRegex"));
            let mut found = Value::Null;
            for row in &rows {
                let cells = row
                    .as_array()
                    .ok_or_else(|| FlowError::service("lookupTable must be a list of rows"))?;
                let Some(cell) = cells.get(key_col).filter(|c| !c.is_null()).map(to_text) else {
                    continue;
                };
                let hit = if use_regex {
                    regex_matches(&cell, &key, ignore_case)?
                } else if ignore_case {
                    cell.to_lowercase() == key.to_lowercase()
                } else {
                    cell == key
                };
                if hit {
                    if let Some(v) = cells.get(value_col).filter(|v| !v.is_null()) {
                        found = Value::String(to_text(v));
                    }
                    break;
                }
            }
            set(p, "value", found)
        }

        // ----- pub.math --------------------------------------------------------------------
        "pub.math:addInts" => int_op(p, |a, b| a.checked_add(b)),
        "pub.math:subtractInts" => int_op(p, |a, b| a.checked_sub(b)),
        "pub.math:multiplyInts" => int_op(p, |a, b| a.checked_mul(b)),
        "pub.math:divideInts" => {
            let (a, b) = (int(p, "num1")?, int(p, "num2")?);
            if b == 0 {
                return Err(FlowError::service("/ by zero"));
            }
            let v = a
                .checked_div(b)
                .ok_or_else(|| FlowError::service("integer overflow"))?;
            out(p, "value", v.to_string())
        }
        "pub.math:addFloats" => float_op(p, |a, b| a + b),
        "pub.math:subtractFloats" => float_op(p, |a, b| a - b),
        "pub.math:multiplyFloats" => float_op(p, |a, b| a * b),
        "pub.math:divideFloats" => float_op(p, |a, b| a / b),
        "pub.math:addObjects" => object_op(p, |a, b| checked(a.checked_add(b)), |a, b| a + b),
        "pub.math:subtractObjects" => object_op(p, |a, b| checked(a.checked_sub(b)), |a, b| a - b),
        "pub.math:multiplyObjects" => object_op(p, |a, b| checked(a.checked_mul(b)), |a, b| a * b),
        "pub.math:divideObjects" => object_op(
            p,
            |a, b| {
                if b == 0 {
                    Err(FlowError::service("/ by zero"))
                } else {
                    checked(a.checked_div(b))
                }
            },
            |a, b| a / b,
        ),
        "pub.math:absoluteValue" => {
            let text = s(p, "num");
            let v = match text.trim().parse::<i64>() {
                Ok(i) => i
                    .checked_abs()
                    .ok_or_else(|| FlowError::service("integer overflow"))?
                    .to_string(),
                Err(_) => java_double_string(float(&text, "num")?.abs()),
            };
            out(p, "positiveNumber", v)
        }
        "pub.math:max" => extreme(p, "maxValue", true),
        "pub.math:min" => extreme(p, "minValue", false),
        "pub.math:addIntList" => int_list(p, 0, i64::checked_add),
        "pub.math:multiplyIntList" => int_list(p, 1, i64::checked_mul),
        "pub.math:addFloatList" => float_list(p, 0.0, |a, b| a + b),
        "pub.math:multiplyFloatList" => float_list(p, 1.0, |a, b| a * b),
        "pub.math:roundNumber" => {
            let text = s(p, "num");
            let dec = Dec::parse(&text).ok_or_else(|| {
                FlowError::service(format!("num is not a valid number: '{text}'"))
            })?;
            let digits = int_or(p, "numberOfDigits", 0)?;
            let mode_name = s(p, "roundingMode");
            let mode = Mode::parse(&mode_name)
                .ok_or_else(|| FlowError::service(format!("Unknown roundingMode '{mode_name}'")))?;
            let rounded = dec
                .round(digits, mode)
                .ok_or_else(|| FlowError::service("roundNumber: number is too large"))?;
            out(p, "roundedNumber", rounded.plain())
        }
        "pub.math:toNumber" => {
            let text = s(p, "num");
            let convert_as = s(p, "convertAs");
            let kind = convert_as
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let decimal = || {
                Dec::parse(&text).ok_or_else(|| {
                    FlowError::service(format!("num is not a valid number: '{text}'"))
                })
            };
            let v = match kind.as_str() {
                "" | "double" => java_double_string(float(&text, "num")?),
                "float" => {
                    let f = float(&text, "num")? as f32;
                    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e7 {
                        format!("{f:.1}")
                    } else {
                        f.to_string()
                    }
                }
                "integer" | "long" | "biginteger" => {
                    let whole = decimal()?
                        .round(0, Mode::Down)
                        .ok_or_else(|| FlowError::service("toNumber: number is too large"))?
                        .plain();
                    let fits = match kind.as_str() {
                        "integer" => whole.parse::<i32>().is_ok(),
                        "long" => whole.parse::<i64>().is_ok(),
                        _ => true,
                    };
                    if !fits {
                        return Err(FlowError::service(format!(
                            "toNumber: {whole} is out of range for {convert_as}"
                        )));
                    }
                    whole
                }
                "bigdecimal" => decimal()?.plain(),
                _ => {
                    return Err(FlowError::service(format!(
                        "Unsupported convertAs '{convert_as}'"
                    )))
                }
            };
            out(p, "num", v)
        }
        "pub.math:randomDouble" => out(p, "number", java_double_string(host::random_f64())),

        // ----- pub.list --------------------------------------------------------------------
        "pub.list:appendToStringList" => {
            let mut items = list(p, "toList");
            items.extend(list(p, "fromList"));
            if let Some(item) = p.get("fromItem").filter(|v| !v.is_null()) {
                items.push(Value::String(to_text(item)));
            }
            set(p, "toList", Value::Array(items))
        }
        "pub.list:sizeOfList" => {
            let n = list(p, "fromList").len();
            out(p, "size", n.to_string())
        }

        // A java.util.Vector is held as a JSON array, like a java.util.List.
        "pub.list:addToList" | "pub.list:addItemToVector" => {
            let (target, list_key, item_key, nulls_key) = if name == "pub.list:addToList" {
                ("toList", "fromList", "fromItem", "allowNulls")
            } else {
                ("vector", "itemList", "item", "addNulls")
            };
            let from_list = list(p, list_key);
            let item = p.get(item_key).cloned();
            if item.is_none() && !matches!(p.get(list_key), Some(Value::Array(_))) {
                return Err(FlowError::service(format!(
                    "{} requires either {item_key} or {list_key}",
                    &name[9..]
                )));
            }
            let nulls = flag(p, nulls_key);
            let mut items = list(p, target);
            items.extend(
                item.into_iter()
                    .chain(from_list)
                    .filter(|v| nulls || !v.is_null()),
            );
            set(p, target, Value::Array(items))
        }
        "pub.list:appendToDocumentList" => {
            let mut items = list(p, "toList");
            items.extend(list(p, "fromList"));
            if let Some(item) = p.get("fromItem").filter(|v| !v.is_null()) {
                items.push(item.clone());
            }
            set(p, "toList", Value::Array(items))
        }
        "pub.list:stringListToDocumentList" => {
            let key = s(p, "key");
            if key.is_empty() {
                return Err(FlowError::service("key is required"));
            }
            let docs: Vec<Value> = list(p, "fromList")
                .into_iter()
                .map(|v| json!({ key.clone(): v }))
                .collect();
            set(p, "toList", Value::Array(docs))
        }
        "pub.list:listToArray" | "pub.list:vectorToArray" => {
            let source = if name == "pub.list:listToArray" {
                "toList"
            } else {
                "vector"
            };
            let items = list(p, source);
            if flag(p, "stronglyType") {
                let mut first = None;
                for v in items.iter().filter(|v| !v.is_null()) {
                    let kind = std::mem::discriminant(v);
                    match first {
                        None => first = Some(kind),
                        Some(k) if k != kind => {
                            return Err(FlowError::service(format!(
                                "{}: the list holds elements of different types",
                                &name[9..]
                            )))
                        }
                        _ => {}
                    }
                }
            }
            set(p, "array", Value::Array(items))
        }

        // ----- pub.io ----------------------------------------------------------------------
        "pub.io:stringToStream" => {
            let text = match p.get("string") {
                Some(Value::Null) | None => return Err(FlowError::service("string is missing")),
                Some(v) => to_text(v),
            };
            check_generated_size(text.len())?;
            let bytes = textutil::encode_text(&text, &s(p, "encoding"))?;
            set(p, "inputStream", iostreams::new_stream(bytes)?)
        }
        "pub.io:bytesToStream" => {
            let bytes = match p.get("bytes") {
                None | Some(Value::Null) => return Err(FlowError::service("bytes is missing")),
                Some(v) => textutil::value_to_bytes(v)?,
            };
            // `new ByteArrayInputStream(buf, offset, length)`: offset and length are clamped.
            let offset = index(p, "offset")?.unwrap_or(0).min(bytes.len());
            let end = match index(p, "length")? {
                Some(n) => offset.saturating_add(n).min(bytes.len()),
                None => bytes.len(),
            };
            set(
                p,
                "stream",
                iostreams::new_stream(bytes[offset..end].to_vec())?,
            )
        }
        "pub.io:streamToBytes" => {
            let bytes = iostreams::required_rest(p, "stream")?;
            set(p, "bytes", textutil::bytes_to_value(&bytes))
        }
        "pub.io:streamToString" => {
            let bytes = iostreams::required_rest(p, "inputStream")?;
            let v = textutil::decode_bytes(&bytes, &s(p, "encoding"))?;
            out(p, "string", v)
        }
        "pub.io:createByteArray" => {
            let n = index(p, "length")?.ok_or_else(|| FlowError::service("length is missing"))?;
            // A byte array is a JSON array of numbers here, much larger than its length suggests.
            if n > MAX_BYTE_ARRAY {
                return Err(FlowError::service(format!(
                    "the byte array would hold {n} bytes, more than the limit of {MAX_BYTE_ARRAY}"
                )));
            }
            set(p, "bytes", textutil::bytes_to_value(&vec![0u8; n]))
        }
        "pub.io:stringToReader" => {
            let text = match p.get("string") {
                Some(Value::Null) | None => return Err(FlowError::service("string is missing")),
                Some(v) => to_text(v),
            };
            check_generated_size(text.len())?;
            set(p, "reader", iostreams::new_reader(&text, true)?)
        }
        "pub.io:streamToReader" => {
            let bytes = iostreams::required_rest(p, "inputStream")?;
            let text = textutil::decode_bytes(&bytes, &s(p, "encoding"))?;
            // An `InputStreamReader`: it cannot be marked.
            set(p, "reader", iostreams::new_reader(&text, false)?)
        }
        "pub.io:readerToString" => {
            let text = iostreams::reader_rest(p, "reader")?;
            out(p, "string", text)
        }
        "pub.io:read" => iostreams::read(p),
        "pub.io:readAsString" => iostreams::read_as_string(p),
        "pub.io:skip" => iostreams::skip(p),
        "pub.io:mark" => iostreams::mark(p),
        "pub.io:reset" => iostreams::reset(p),
        "pub.io:markSupported" => iostreams::mark_supported(p),
        "pub.io:close" => iostreams::close(p),

        // ----- pub.utils -------------------------------------------------------------------
        "pub.utils:deepClone" => {
            let original = p
                .get("originalObject")
                .cloned()
                .ok_or_else(|| FlowError::service("originalObject is missing"))?;
            set(p, "clonedObject", original)
        }
        "pub.utils:generateUUID" => {
            let mut b = host::random_bytes(16);
            b[6] = b[6] & 0x0f | 0x40;
            b[8] = b[8] & 0x3f | 0x80;
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            let v = format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            );
            out(p, "UUID", v)
        }

        // ----- pub.flow --------------------------------------------------------------------
        "pub.flow:getLastError" => {
            if let Some(e) = last_error {
                set(
                    p,
                    "lastError",
                    json!({
                        "error": e.message,
                        "errorType": e.name,
                        "localizedError": e.message,
                    }),
                )?;
            }
            Ok(())
        }
        "pub.flow:getLastFailureCaught" => {
            if let Some(e) = last_error {
                set(
                    p,
                    "failure",
                    json!({ "name": e.name, "message": e.message }),
                )?;
                out(p, "failureMessage", e.message.clone())?;
                // the server names the Java class
                let class = match e.name.as_str() {
                    n @ ("ServiceException" | "ISRuntimeException") => {
                        format!("com.wm.app.b2b.server.{n}")
                    }
                    "ftpCException" => "com.wm.net.ftpCException".to_string(),
                    n => n.to_string(),
                };
                out(p, "failureName", class)?;
            }
            Ok(())
        }
        "pub.flow:debugLog" => {
            logs.push(s(p, "message"));
            Ok(())
        }

        // ----- pub.json --------------------------------------------------------------------
        "pub.json:documentToJSONString" => {
            let doc = p
                .get("document")
                .cloned()
                .unwrap_or(Value::Object(Default::default()));
            let pretty = flag(p, "prettyPrint");
            let json_str = if pretty {
                serde_json::to_string_pretty(&doc)
            } else {
                serde_json::to_string(&doc)
            }
            .map_err(|e| FlowError::service(format!("JSON serialization failed: {e}")))?;
            out(p, "jsonString", json_str)
        }
        "pub.json:jsonStringToDocument" => {
            let json_str = s(p, "jsonString");
            let doc: Value = if json_str.trim().is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(&json_str)
                    .map_err(|e| FlowError::service(format!("Invalid JSON: {e}")))?
            };
            set(p, "document", doc)
        }
        "pub.json:documentToJSON" => {
            let doc = p
                .get("document")
                .cloned()
                .unwrap_or(Value::Object(Default::default()));
            let load_as = s(p, "loadAs").to_lowercase();
            let pretty = flag(p, "prettyPrint");
            if load_as == "bytes"
                || load_as == "stream"
                || load_as == "string"
                || load_as.is_empty()
            {
                let json_str = if pretty {
                    serde_json::to_string_pretty(&doc)
                } else {
                    serde_json::to_string(&doc)
                }
                .map_err(|e| FlowError::service(format!("JSON serialization failed: {e}")))?;
                out(p, "jsonObj", json_str)
            } else {
                set(p, "jsonObj", doc)
            }
        }
        "pub.json:jsonStreamToDocument" => {
            let json_str = match stream_text(p.get("jsonStream"))? {
                Some(text) => text,
                None => s(p, "jsonStream"),
            };
            let doc: Value = if json_str.trim().is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_str(&json_str)
                    .map_err(|e| FlowError::service(format!("Invalid JSON stream: {e}")))?
            };
            set(p, "document", doc)
        }

        // ----- pub.xml ---------------------------------------------------------------------
        "pub.xml:xmlStringToXMLNode" | "pub.xml:xmlStringToEnhancedXMLNode" => {
            let xml_data = s(p, "xmldata");
            if xml_data.trim().is_empty() {
                return Err(FlowError::service("xmldata is empty"));
            }
            let el = xml::parse_xml(&xml_data)?;
            set(p, "node", el.to_json_value())
        }
        "pub.xml:xmlNodeToDocument" => {
            let node_val = p.get("node").cloned().unwrap_or(Value::Null);
            let attr_prefix = {
                let ap = s(p, "attrPrefix");
                if ap.is_empty() {
                    "@".to_string()
                } else {
                    ap
                }
            };
            let make_arrays = if p.get("makeArrays").is_some() {
                flag(p, "makeArrays")
            } else {
                true
            };
            let arrays: Vec<String> = list(p, "arrays").iter().map(to_text).collect();
            let documents: Vec<String> = list(p, "documents").iter().map(to_text).collect();

            let el = if let Some(el) = xml::XmlElement::from_json_value(&node_val) {
                el
            } else if let Some(xml_str) = node_val.as_str() {
                xml::parse_xml(xml_str)?
            } else {
                return Err(FlowError::service("node is not a valid XML node"));
            };

            let doc =
                xml::xml_element_to_document(&el, &attr_prefix, make_arrays, &arrays, &documents);
            set(p, "document", doc)
        }
        "pub.xml:documentToXMLString" => {
            let doc = p
                .get("document")
                .cloned()
                .unwrap_or(Value::Object(Default::default()));
            let attr_prefix = {
                let ap = s(p, "attrPrefix");
                if ap.is_empty() {
                    "@".to_string()
                } else {
                    ap
                }
            };
            let add_header = if p.get("addHeader").is_some() {
                flag(p, "addHeader")
            } else {
                true
            };
            let pretty = flag(p, "prettyPrint");
            let xml_str = xml::document_to_xml(&doc, &attr_prefix, add_header, pretty)?;
            out(p, "xmldata", xml_str)
        }
        "pub.xml:freeXMLNode" => Ok(()),
        "pub.xml:getXMLNodeType" => {
            let node_val = p.get("rootNode").cloned().unwrap_or(Value::Null);
            let el = xml::XmlElement::from_json_value(&node_val)
                .ok_or_else(|| FlowError::service("rootNode is not a valid XML node"))?;
            let (prefix, local) = match el.name.split_once(':') {
                Some((pre, local)) => (Some(pre), local),
                None => (None, el.name.as_str()),
            };
            let ns_attr = match prefix {
                Some(pre) => format!("xmlns:{pre}"),
                None => "xmlns".to_string(),
            };
            if let Some(id) = &el.system_id {
                out(p, "systemID", id.clone())?;
            }
            if let Some(id) = &el.public_id {
                out(p, "publicID", id.clone())?;
            }
            if let Some(ns) = el.attributes.get(&ns_attr) {
                out(p, "rootNamespace", ns.clone())?;
            }
            if let Some(pre) = prefix {
                out(p, "rootNSPrefix", pre.to_string())?;
            }
            out(p, "rootLocalName", local.to_string())
        }

        "pub.json:getArrayIterator" => crate::jsoniter::get_array_iterator(p),
        "pub.json:getNextBatch" => crate::jsoniter::get_next_batch(p),
        "pub.json:closeArrayIterator" => crate::jsoniter::close_array_iterator(p),
        "pub.json:jsonToDocument" => {
            let parsed: Value = match p.get("jsonData") {
                Some(Value::String(t)) if !t.trim().is_empty() => serde_json::from_str(t)
                    .map_err(|e| FlowError::service(format!("Invalid JSON: {e}")))?,
                Some(Value::String(_)) | Some(Value::Null) | None => {
                    Value::Object(Default::default())
                }
                Some(other) => other.clone(),
            };
            // A document needs a name for a root array or a root value.
            let doc = match parsed {
                Value::Object(_) => parsed,
                Value::Array(_) => json!({ "$rootArray": parsed }),
                other => json!({ "$rootValue": other }),
            };
            set(p, "document", doc)
        }
        "pub.json.schema:validate" => {
            let instance = if let Some(val) = p.get("jsonString") {
                let text = to_text(val);
                if text.trim().is_empty() {
                    return Err(FlowError::service("Invalid JSON string: empty input"));
                }
                serde_json::from_str::<Value>(&text)
                    .map_err(|e| FlowError::service(format!("Invalid JSON string: {e}")))?
            } else if let Some(stream_val) = p.get("jsonStream") {
                let text = match stream_text(Some(stream_val))? {
                    Some(t) => t,
                    None => to_text(stream_val),
                };
                if text.trim().is_empty() {
                    return Err(FlowError::service("Invalid JSON stream: empty input"));
                }
                serde_json::from_str::<Value>(&text)
                    .map_err(|e| FlowError::service(format!("Invalid JSON stream: {e}")))?
            } else if let Some(doc_val) = p.get("jsonDocument") {
                doc_val.clone()
            } else {
                return Err(FlowError::service(
                    "One of jsonString, jsonStream, or jsonDocument must be provided",
                ));
            };

            let schema_str = {
                let sp = s(p, "schemaPath");
                if !sp.is_empty() {
                    sp
                } else {
                    s(p, "conformsTo")
                }
            };

            let schema_val: Value = if !schema_str.trim().is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&schema_str) {
                    v
                } else {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        if let Ok(content) = std::fs::read_to_string(&schema_str) {
                            serde_json::from_str::<Value>(&content).map_err(|e| {
                                FlowError::service(format!(
                                    "Invalid JSON schema in {schema_str}: {e}"
                                ))
                            })?
                        } else {
                            return Err(FlowError::service(format!(
                                "Failed to load JSON schema from '{schema_str}'"
                            )));
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        return Err(FlowError::service(format!(
                            "Invalid JSON schema or unresolved schemaPath: '{schema_str}'"
                        )));
                    }
                }
            } else if let Some(schema_obj) = p.get("schema").or_else(|| p.get("jsonSchema")) {
                schema_obj.clone()
            } else {
                return Err(FlowError::service("schemaPath or conformsTo is required"));
            };

            let errors = crate::jsonschema::validate(&instance, &schema_val)?;
            let is_valid = errors.is_empty();
            let err_values: Vec<Value> = errors.into_iter().map(|e| e.to_value()).collect();

            out(
                p,
                "isValid",
                if is_valid {
                    "true".to_string()
                } else {
                    "false".to_string()
                },
            )?;
            set(p, "errors", Value::Array(err_values))?;
            Ok(())
        }

        // ----- pub.security ------------------------------------------------------------------
        // Checked on Integration Server 11.1 (2026-12-11): UTF-8 input, lower-case hex output,
        // default SHA-256 (also for an empty name), a blank `inputString` is an error and an
        // unknown name gives `status` "failure" with no `hashedValue`. A `saltValue` (byte[]) is
        // put in front of the UTF-8 bytes of `inputString`; an empty one changes nothing.
        "pub.security:generateHashValue" => {
            let input = opt(p, "inputString").unwrap_or_default();
            if input.trim().is_empty() {
                return Err(FlowError::service(
                    "[ISS.0086.9717] The inputString parameter is empty.",
                ));
            }
            let mut data = match p.get("saltValue") {
                None | Some(Value::Null) => Vec::new(),
                Some(v @ Value::Array(_)) => textutil::value_to_bytes(v)?,
                Some(_) => {
                    return Err(FlowError::service(
                        "[ISS.0086.9730] The saltValue must be of type byte[].",
                    ))
                }
            };
            check_generated_size(data.len().saturating_add(input.len()))?;
            data.extend_from_slice(input.as_bytes());
            let name = opt(p, "hashAlgorithm")
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "SHA-256".to_string());
            match hash::lookup(&name) {
                hash::Lookup::Known(algorithm) => {
                    let hex = hash::hex_digest(algorithm, &data);
                    out(p, "hashedValue", hex)?;
                    out(p, "status", "success".to_string())
                }
                hash::Lookup::Unknown => out(p, "status", "failure".to_string()),
            }
        }
        // 16 random bytes (the server returned 24 base64 characters twice in a row).
        "pub.security:generateSalt" => {
            set(
                p,
                "saltValue",
                textutil::bytes_to_value(&host::random_bytes(16)),
            )?;
            out(p, "status", "success".to_string())
        }

        // Probed on Integration Server 11.1 over REST (2026-12-11), which cannot send a byte[]:
        // an empty `algorithm` is ISS.0086.9077, `NOPE` and `SHA3-*` are ISS.0086.9078, no input is
        // ISS.0086.9383 and a String or JSON list as `input` is ISS.0086.9075. A byte[] and the
        // names the server accepts beyond the documented five were not probed. `inputAsStream` is
        // refused.
        "pub.security.util:createMessageDigest" => {
            let name = match p.get("algorithm") {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => {
                    return Err(FlowError::service(
                        "[ISS.0086.9077] No algorithm has been specified",
                    ))
                }
            };
            let algorithm = match hash::lookup(&name) {
                hash::Lookup::Known(a) if !matches!(a, hash::Algorithm::Sha3(_)) => a,
                _ => {
                    return Err(FlowError::service(
                        "[ISS.0086.9078] Unsupported algorithm specified",
                    ))
                }
            };
            if !matches!(p.get("inputAsStream"), None | Some(Value::Null)) {
                return Err(FlowError::service(
                    "inputAsStream is not supported by this runtime",
                ));
            }
            let data = match p.get("input") {
                None | Some(Value::Null) => {
                    return Err(FlowError::service(
                        "[ISS.0086.9383] Input must be a byte array or an inputstream.",
                    ))
                }
                Some(v @ Value::Array(_)) => textutil::value_to_bytes(v)?,
                Some(_) => {
                    return Err(FlowError::service("[ISS.0086.9075] Input not a byte array"))
                }
            };
            set(
                p,
                "output",
                textutil::bytes_to_value(&hash::digest(algorithm, &data)),
            )
        }
        "pub.security.util:createSecureString" => {
            let has_str = p.get("string").is_some_and(|v| !v.is_null());
            let has_bytes = p.get("bytes").is_some_and(|v| !v.is_null());
            let has_chars = p.get("chars").is_some_and(|v| !v.is_null());
            let count = (has_str as usize) + (has_bytes as usize) + (has_chars as usize);
            if count != 1 {
                return Err(FlowError::service(
                    "[ISS.0086.9248] You must specify only one of string, bytes, or chars.",
                ));
            }
            let enc = opt(p, "encoding").unwrap_or_default();
            let text = if has_str {
                s(p, "string")
            } else if has_bytes {
                let raw_bytes = textutil::value_to_bytes(p.get("bytes").unwrap_or(&Value::Null))?;
                textutil::decode_bytes(&raw_bytes, &enc)?
            } else {
                let chars_val = p.get("chars").unwrap();
                match chars_val {
                    Value::Array(arr) => arr.iter().map(to_text).collect::<String>(),
                    other => to_text(other),
                }
            };
            check_generated_size(text.len())?;
            out(p, "secureString", text)
        }
        "pub.security.util:convertSecureString" => {
            let Some(sec) = opt(p, "secureString") else {
                return Err(FlowError::service(
                    "[ISS.0086.9249] Missing Parameter: secureString",
                ));
            };
            let ret = s(p, "returnAs").trim().to_ascii_lowercase();
            if ret.is_empty() {
                return Err(FlowError::service(
                    "[ISS.0086.9249] Missing Parameter: returnAs",
                ));
            }
            match ret.as_str() {
                "string" => out(p, "string", sec),
                "bytes" | "byte[]" => set(p, "bytes", textutil::bytes_to_value(sec.as_bytes())),
                "chars" | "char[]" => {
                    let chars: Vec<Value> =
                        sec.chars().map(|c| Value::String(c.to_string())).collect();
                    set(p, "chars", Value::Array(chars))
                }
                _ => Err(FlowError::service(format!(
                    "[ISS.0086.9250] Invalid returnAs parameter: {}",
                    s(p, "returnAs")
                ))),
            }
        }
        "pub.security.util:destroySecureString" => {
            if opt(p, "secureString").is_none() {
                return Err(FlowError::service(
                    "[ISS.0086.9249] Missing Parameter: secureString",
                ));
            }
            if let Some(obj) = p.as_object_mut() {
                obj.remove("secureString");
            }
            Ok(())
        }
        // ----- pub.date, pub.hashtable, pub.document, pub.storage: own modules -------------
        n if n.starts_with("pub.date:") => datetime::call(n, p),
        n if n.starts_with("pub.datetime:") => javatime::call(n, p),
        n if n.starts_with("pub.hashtable:") || n.starts_with("pub.document:") => {
            collections::call(n, p)
        }
        n if n.starts_with("pub.flow:") => crate::flowsvc::call(n, p, last_error, logs),
        n if n.starts_with("pub.storage:") => crate::storage::call(n, p),
        n if n.starts_with("pub.synchronization.") => crate::synchronization::call(n, p),
        n if n.starts_with("pub.xmldata:") => crate::xmldata::call(n, p),
        n if n.starts_with("pub.mime:") => crate::mime::call(n, p),
        n if n.starts_with("pub.cache") => crate::cache::call(n, p),
        n if n.starts_with("pub.compress:") => crate::compress::call(n, p),
        "pub.client:smtp" => crate::smtp::call(name, p),
        "pub.client:ftp" => crate::ftp::call(name, p),
        "pub.client:restClient" => crate::restclient::call(name, p),
        n if n.starts_with("pub.client.ftp:") => crate::ftp::call(n, p),
        n if n.starts_with("pub.client.ldap:") => crate::ldap::call(n, p),
        n if n.starts_with("pub.client:") => crate::http::call(n, p),
        n if n.starts_with("pub.client.oauth:") => crate::oauth::call(n, p),
        n if n.starts_with("pub.file:") => crate::file::call(n, p),
        n if n.starts_with("pub.report:") => crate::report::call(n, p),

        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

// ----- helpers ---------------------------------------------------------------------------

/// The rest of a stream value read as UTF-8 text (the stream is then at its end), or `None` when
/// the value is not a stream.
pub(crate) fn stream_text(v: Option<&Value>) -> Result<Option<String>, FlowError> {
    let Some(bytes) = iostreams::take_rest(v)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| FlowError::service("the stream is not valid UTF-8 text"))
}

/// Input as text; a missing or null input is an empty string.
pub(crate) fn s(p: &Value, name: &str) -> String {
    p.get(name).map(to_text).unwrap_or_default()
}

pub(crate) fn flag(p: &Value, name: &str) -> bool {
    s(p, name).trim().eq_ignore_ascii_case("true")
}

/// Input as text; `None` when it is missing or null.
fn opt(p: &Value, name: &str) -> Option<String> {
    p.get(name).filter(|v| !v.is_null()).map(to_text)
}

fn opt_is_null(p: &Value, name: &str) -> bool {
    p.get(name).is_none_or(Value::is_null)
}

/// Sets `value` to `f(inString)`. A missing or null `inString` (or `None` from `f`) gives a null
/// `value`, not an error, as in Integration Server.
fn map_in(p: &mut Value, f: impl FnOnce(&str) -> Option<String>) -> Res {
    let v = opt(p, "inString")
        .and_then(|t| f(&t))
        .map_or(Value::Null, Value::String);
    set(p, "value", v)
}

pub(crate) fn list(p: &Value, name: &str) -> Vec<Value> {
    match p.get(name) {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

pub(crate) fn set(p: &mut Value, name: &str, v: Value) -> Res {
    match p.as_object_mut() {
        Some(o) => {
            o.insert(name.to_string(), v);
            Ok(())
        }
        None => Err(FlowError::service("the pipeline is not a document")),
    }
}

pub(crate) fn out(p: &mut Value, name: &str, v: String) -> Res {
    set(p, name, Value::String(v))
}

/// A non-negative index input; `None` when the input is missing or empty.
fn index(p: &Value, name: &str) -> Result<Option<usize>, FlowError> {
    let t = s(p, name);
    if t.trim().is_empty() {
        return Ok(None);
    }
    t.trim().parse::<usize>().map(Some).map_err(|_| {
        FlowError::service(format!("{name} must be a non-negative integer, got '{t}'"))
    })
}

/// `fromIndex` of `indexOf`: empty means 0 and a negative value is treated as 0. Anything that is
/// not a 32-bit integer is an error.
fn from_index(p: &Value) -> Result<usize, FlowError> {
    let t = s(p, "fromIndex");
    if t.trim().is_empty() {
        return Ok(0);
    }
    t.trim()
        .parse::<i32>()
        .map(|n| n.max(0) as usize)
        .map_err(|_| FlowError::service(format!("fromIndex must be an integer, got '{t}'")))
}

/// `inString` for `isNullOrBlank` and `isNullEmptyOrWhitespace`: `None` when it is null. A key that
/// is absent is an error unless `ifPresent` is `"true"`.
fn input_or_absent(p: &Value) -> Result<Option<String>, FlowError> {
    if p.get("inString").is_none() && !flag(p, "ifPresent") {
        return Err(FlowError::service(
            "[ISS.0086.9252] key[inString] does not exist in the pipeline",
        ));
    }
    Ok(opt(p, "inString"))
}

/// Whether `java.lang.Double.parseDouble` accepts the text: surrounding characters up to U+0020
/// are trimmed, then a decimal or hexadecimal float with an optional sign and a trailing `f`, `F`,
/// `d` or `D`, or `NaN` or `Infinity`.
fn is_java_double(text: &str) -> bool {
    let t = text.trim_matches(|c| c <= ' ');
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    if t == "NaN" || t == "Infinity" {
        return true;
    }
    let t = t.strip_suffix(['f', 'F', 'd', 'D']).unwrap_or(t);
    // A hex float needs the binary exponent; the digits are hex.
    let (hex, t) = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(rest) => (true, rest),
        None => (false, t),
    };
    let (mantissa, exponent) = match t.split_once(if hex { ['p', 'P'] } else { ['e', 'E'] }) {
        Some((m, e)) => (m, Some(e)),
        None => (t, None),
    };
    if hex && exponent.is_none() {
        return false;
    }
    let digit = |c: char| {
        if hex {
            c.is_ascii_hexdigit()
        } else {
            c.is_ascii_digit()
        }
    };
    let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && frac.is_empty() || !whole.chars().chain(frac.chars()).all(digit) {
        return false;
    }
    match exponent {
        None => true,
        Some(e) => {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && e.chars().all(|c| c.is_ascii_digit())
        }
    }
}

/// Longest text, in characters, that a service may be asked to build from a number in its input
/// (for example the `length` of `pub.string:padLeft`). Larger requests are a service error
/// instead of an allocation failure, which would abort the whole WebAssembly instance.
const MAX_GENERATED_TEXT: usize = 10_000_000;

/// Most bytes `pub.io:createByteArray` creates.
const MAX_BYTE_ARRAY: usize = 1_000_000;

pub(crate) fn check_generated_size(size: usize) -> Res {
    if size > MAX_GENERATED_TEXT {
        return Err(FlowError::service(format!(
            "the result would be {size} characters, more than the limit of {MAX_GENERATED_TEXT}"
        )));
    }
    Ok(())
}

/// `padLeft` and `padRight`. Text longer than `length` is cut (`padLeft` keeps the last `length`
/// characters, `padRight` the first). An empty `padString` pads with spaces. `padLeft` fills from
/// the start of `padString`; `padRight` aligns the end of the repeated `padString` with the end of
/// the result.
fn pad(p: &mut Value, left: bool) -> Res {
    let Some(input) = opt(p, "inString") else {
        return set(p, "value", Value::Null);
    };
    let total = match opt(p, "length") {
        None => {
            return Err(FlowError::service(
                "[ISS.0086.9249] Missing Parameter: length",
            ))
        }
        Some(t) => t.trim().parse::<usize>().map_err(|_| {
            FlowError::service("[ISS.0086.9250] Parameter [length] is not of type: [Integer]")
        })?,
    };
    check_generated_size(total)?;
    let pad: Vec<char> = match opt(p, "padString") {
        Some(t) if !t.is_empty() => t.chars().collect(),
        _ => vec![' '],
    };
    let chars: Vec<char> = input.chars().collect();
    let v: String = if chars.len() >= total {
        let (from, to) = if left {
            (chars.len() - total, chars.len())
        } else {
            (0, total)
        };
        chars[from..to].iter().collect()
    } else {
        let n = total - chars.len();
        let start = if left {
            0
        } else {
            (pad.len() - n % pad.len()) % pad.len()
        };
        let fill = (0..n).map(|j| pad[(start + j) % pad.len()]);
        if left {
            fill.chain(chars).collect()
        } else {
            chars.into_iter().chain(fill).collect()
        }
    };
    out(p, "value", v)
}

fn int(p: &Value, name: &str) -> Result<i64, FlowError> {
    let t = s(p, name);
    t.trim()
        .parse::<i64>()
        .map_err(|_| FlowError::service(format!("{name} is not a valid integer: '{t}'")))
}

#[cfg(feature = "regex")]
fn regex_replace(input: &str, pattern: &str, with: &str) -> Result<String, FlowError> {
    crate::regex::Regex::new(pattern)?.replace_all(input, with)
}

#[cfg(feature = "regex")]
fn regex_split(input: &str, pattern: &str) -> Result<Vec<String>, FlowError> {
    crate::regex::Regex::new(pattern)?.split(input)
}

/// Whether the whole of `text` matches `pattern` (`lookupTable` with `useRegex`). With
/// `ignore_case`, both sides are lower-cased; escapes such as `\D` in the pattern are kept.
#[cfg(feature = "regex")]
fn regex_matches(pattern: &str, text: &str, ignore_case: bool) -> Result<bool, FlowError> {
    let (pattern, text) = if ignore_case {
        let mut lowered = String::new();
        let mut escaped = false;
        for c in pattern.chars() {
            lowered.push(if escaped {
                c
            } else {
                c.to_lowercase().next().unwrap_or(c)
            });
            escaped = !escaped && c == '\\';
        }
        (lowered, text.to_lowercase())
    } else {
        (pattern.to_string(), text.to_string())
    };
    let re = crate::regex::Regex::new(&format!("^(?:{pattern})$"))?;
    let chars: Vec<char> = text.chars().collect();
    Ok(re.find_at(&chars, 0)?.is_some())
}

#[cfg(not(feature = "regex"))]
const NO_REGEX: &str =
    "useRegex needs a build with the `regex` feature (fsl-wasm/build.ps1 -Regex)";

#[cfg(not(feature = "regex"))]
fn regex_replace(_: &str, _: &str, _: &str) -> Result<String, FlowError> {
    Err(FlowError::service(format!(
        "pub.string:replace: {NO_REGEX}"
    )))
}

#[cfg(not(feature = "regex"))]
fn regex_split(_: &str, _: &str) -> Result<Vec<String>, FlowError> {
    Err(FlowError::service(format!(
        "pub.string:tokenize: {NO_REGEX}"
    )))
}

#[cfg(not(feature = "regex"))]
fn regex_matches(_: &str, _: &str, _: bool) -> Result<bool, FlowError> {
    Err(FlowError::service(format!(
        "pub.string:lookupTable: {NO_REGEX}"
    )))
}

/// An integer input; a missing or empty input gives `default`.
pub(crate) fn int_or(p: &Value, name: &str, default: i64) -> Result<i64, FlowError> {
    if s(p, name).trim().is_empty() {
        Ok(default)
    } else {
        int(p, name)
    }
}

/// `addIntList` / `multiplyIntList`: folds `numList` with `f`, starting from `start`.
fn int_list(p: &mut Value, start: i64, f: impl Fn(i64, i64) -> Option<i64>) -> Res {
    let mut acc = start;
    for item in list(p, "numList") {
        let text = to_text(&item);
        let n = text.trim().parse::<i64>().map_err(|_| {
            FlowError::service(format!("numList holds an invalid integer: '{text}'"))
        })?;
        acc = f(acc, n).ok_or_else(|| FlowError::service("integer overflow"))?;
    }
    out(p, "value", acc.to_string())
}

/// `addFloatList` / `multiplyFloatList`.
fn float_list(p: &mut Value, start: f64, f: impl Fn(f64, f64) -> f64) -> Res {
    let mut acc = start;
    for item in list(p, "numList") {
        acc = f(acc, float(&to_text(&item), "numList")?);
    }
    out(p, "value", java_double_string(acc))
}

fn int_op(p: &mut Value, f: impl Fn(i64, i64) -> Option<i64>) -> Res {
    let (a, b) = (int(p, "num1")?, int(p, "num2")?);
    let v = f(a, b).ok_or_else(|| FlowError::service("integer overflow"))?;
    out(p, "value", v.to_string())
}

fn float(text: &str, name: &str) -> Result<f64, FlowError> {
    parse_num(text)
        .ok_or_else(|| FlowError::service(format!("{name} is not a valid number: '{text}'")))
}

fn float_op(p: &mut Value, f: impl Fn(f64, f64) -> f64) -> Res {
    let a = float(&s(p, "num1"), "num1")?;
    let b = float(&s(p, "num2"), "num2")?;
    out(p, "value", java_double_string(f(a, b)))
}

fn checked(v: Option<i64>) -> Result<i64, FlowError> {
    v.ok_or_else(|| FlowError::service("integer overflow"))
}

/// A `java.lang.Number` operand: text without `.` or an exponent is an integer (Byte, Short,
/// Integer and Long all become `i64`), anything else that parses is a Double.
enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    fn read(p: &Value, name: &str) -> Result<Number, FlowError> {
        let text = s(p, name);
        if let Ok(i) = text.trim().parse::<i64>() {
            return Ok(Number::Int(i));
        }
        float(&text, name).map(Number::Float)
    }

    fn as_f64(&self) -> f64 {
        match *self {
            Number::Int(i) => i as f64,
            Number::Float(f) => f,
        }
    }
}

/// `addObjects` and its siblings. Follows the binary numeric promotion of the catalog: when
/// either operand is a Double both become Double, otherwise the operation is on 64-bit integers.
/// Float cannot be told apart from Double in text, so it is treated as Double.
fn object_op(
    p: &mut Value,
    int_f: impl Fn(i64, i64) -> Result<i64, FlowError>,
    float_f: impl Fn(f64, f64) -> f64,
) -> Res {
    let a = Number::read(p, "num1")?;
    let b = Number::read(p, "num2")?;
    let v = match (&a, &b) {
        (Number::Int(x), Number::Int(y)) => int_f(*x, *y)?.to_string(),
        _ => java_double_string(float_f(a.as_f64(), b.as_f64())),
    };
    out(p, "value", v)
}

/// `max` / `min`: the winning element keeps the text it had in the list.
fn extreme(p: &mut Value, output: &str, want_max: bool) -> Res {
    let mut best: Option<(f64, String)> = None;
    for item in list(p, "numList") {
        let text = to_text(&item);
        let n = float(&text, "numList")?;
        let better = match &best {
            None => true,
            Some((b, _)) => (want_max && n > *b) || (!want_max && n < *b),
        };
        if better {
            best = Some((n, text));
        }
    }
    match best {
        Some((_, text)) => out(p, output, text),
        None => Err(FlowError::service("numList is empty")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, mut pipe: Value) -> Result<Value, FlowError> {
        let mut logs = Vec::new();
        call(name, &mut pipe, None, &mut logs).expect("service is supported")?;
        Ok(pipe)
    }

    #[test]
    fn every_supported_name_is_dispatched() {
        for name in SUPPORTED {
            let mut logs = Vec::new();
            let r = call(name, &mut json!({}), None, &mut logs);
            assert!(r.is_some(), "{name} is listed but not dispatched");
            if let Some(Err(e)) = r {
                assert!(
                    !e.message.contains("no implementation"),
                    "{name} has no match arm"
                );
            }
        }
    }

    #[test]
    fn unknown_service_is_none() {
        let mut logs = Vec::new();
        assert!(call("pub.client:soapHTTP", &mut json!({}), None, &mut logs).is_none());
        assert!(call(
            "pub.client.oauth:getRefreshToken",
            &mut json!({}),
            None,
            &mut logs
        )
        .is_none());
    }

    #[test]
    fn string_services() {
        let r = run(
            "pub.string:concat",
            json!({"inString1": "a", "inString2": "b"}),
        )
        .unwrap();
        assert_eq!(r["value"], "ab");
        let r = run(
            "pub.string:substring",
            json!({"inString": "hello", "beginIndex": "1", "endIndex": "3"}),
        )
        .unwrap();
        assert_eq!(r["value"], "el");
        assert!(run(
            "pub.string:substring",
            json!({"inString": "hi", "beginIndex": "5"})
        )
        .is_err());
        let r = run(
            "pub.string:indexOf",
            json!({"inString": "banana", "subString": "na", "fromIndex": "3"}),
        )
        .unwrap();
        assert_eq!(r["value"], "4");
        let r = run(
            "pub.string:indexOf",
            json!({"inString": "abc", "subString": "z"}),
        )
        .unwrap();
        assert_eq!(r["value"], "-1");
        let r = run(
            "pub.string:padLeft",
            json!({"inString": "7", "padString": "0", "length": "3"}),
        )
        .unwrap();
        assert_eq!(r["value"], "007");
        let r = run(
            "pub.string:padRight",
            json!({"inString": "7", "padString": "ab", "length": "4"}),
        )
        .unwrap();
        assert_eq!(r["value"], "7bab");
        let r = run(
            "pub.string:trim",
            json!({"inString": "  x  ", "type": "left"}),
        )
        .unwrap();
        // `type` is ignored: both ends are trimmed.
        assert_eq!(r["value"], "x");
        let r = run(
            "pub.string:tokenize",
            json!({"inString": "a,b,,c", "delim": ","}),
        )
        .unwrap();
        assert_eq!(r["valueList"], json!(["a", "b", "c"]));
        let r = run(
            "pub.string:makeString",
            json!({"elementList": ["a", null, "b"], "separator": "-"}),
        )
        .unwrap();
        assert_eq!(r["value"], "a-b");
        let r = run(
            "pub.string:replace",
            json!({"inString": "a.b.c", "searchString": ".", "replaceString": "-"}),
        )
        .unwrap();
        assert_eq!(r["value"], "a-b-c");
        #[cfg(not(feature = "regex"))]
        assert!(run(
            "pub.string:replace",
            json!({"inString": "a", "searchString": "a", "useRegex": "true"})
        )
        .is_err());
    }
    #[test]
    fn size_requests_over_the_limit_are_errors() {
        // Found by tests/fuzz.rs: these used to abort the whole instance with an allocation failure.
        assert!(run(
            "pub.string:padLeft",
            json!({"inString": "x", "padString": "ab", "length": "99999999999"})
        )
        .is_err());
        let big = "a".repeat(200_000);
        let err = run(
            "pub.string:replace",
            json!({"inString": big, "searchString": "a", "replaceString": big}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
        // Just under the limit still works.
        let r = run(
            "pub.string:padLeft",
            json!({"inString": "x", "padString": "0", "length": "1000"}),
        )
        .unwrap();
        assert_eq!(r["value"].as_str().unwrap().len(), 1000);
    }

    #[cfg(feature = "regex")]
    #[test]
    fn use_regex_in_replace_and_tokenize() {
        let r = run("pub.string:replace", json!({"inString": "a1b22", "searchString": "\\d+", "replaceString": "#", "useRegex": "true"})).unwrap();
        assert_eq!(r["value"], "a#b#");
        let r = run("pub.string:replace", json!({"inString": "John Smith", "searchString": "(\\w+) (\\w+)", "replaceString": "$2, $1", "useRegex": "true"})).unwrap();
        assert_eq!(r["value"], "Smith, John");
        let r = run(
            "pub.string:tokenize",
            json!({"inString": "a, b;c", "delim": "[,;]\\s*", "useRegex": "true"}),
        )
        .unwrap();
        assert_eq!(r["valueList"], json!(["a", "b", "c"]));
        assert!(run(
            "pub.string:replace",
            json!({"inString": "a", "searchString": "(a", "useRegex": "true"})
        )
        .is_err());
    }
    #[test]
    fn string_length_counts_utf16_units_or_bytes() {
        let r = run("pub.string:length", json!({"inString": "h\u{e9}llo"})).unwrap();
        assert_eq!(r["value"], "5");
        // an astral character is two UTF-16 units in Java
        let r = run("pub.string:length", json!({"inString": "\u{1F600}"})).unwrap();
        assert_eq!(r["value"], "2");
        let r = run(
            "pub.string:length",
            json!({"inString": "h\u{e9}llo", "encoding": "UTF-8"}),
        )
        .unwrap();
        assert_eq!(r["value"], "6");
        let r = run("pub.string:length", json!({})).unwrap();
        assert!(r["value"].is_null());
    }

    #[test]
    fn string_predicates() {
        assert!(run("pub.string:isNullOrBlank", json!({})).is_err());
        let r = run("pub.string:isNullOrBlank", json!({"ifPresent": "true"})).unwrap();
        assert_eq!(r["isNullOrBlank"], "true");
        assert_eq!(r["isNullorBlank"], "true");
        let r = run(
            "pub.string:isNullEmptyOrWhitespace",
            json!({"inString": "  "}),
        )
        .unwrap();
        assert_eq!(r["isNullEmptyOrWhitespace"], "true");
        let r = run("pub.string:isNumber", json!({"inString": "12.5"})).unwrap();
        assert_eq!(r["isNumber"], "true");
        let r = run(
            "pub.string:compareStrings",
            json!({"inString1": "a", "inString2": "A"}),
        )
        .unwrap();
        assert_eq!(r["isEqual"], "false");
    }

    #[test]
    fn is_date_lookup_dictionary_and_lookup_table() {
        let ok = |v: Value| v["isDate"].clone();
        let r = run(
            "pub.string:isDate",
            json!({"inString": "2024-03-05", "pattern": "yyyy-MM-dd"}),
        )
        .unwrap();
        assert_eq!(ok(r), "true");
        let r = run(
            "pub.string:isDate",
            json!({"inString": "05/03/2024", "pattern": "yyyy-MM-dd"}),
        )
        .unwrap();
        assert_eq!(ok(r), "false");
        let r = run("pub.string:isDate", json!({"pattern": "yyyy-MM-dd"})).unwrap();
        assert_eq!(ok(r), "false");
        // Strict like the server: trailing text and leading blanks pass, out-of-range fields do not.
        for (text, pattern, expected) in [
            ("20240105", "yyyyMMdd", "true"),
            ("2024-01-05", "yyyy-MM-dd HH", "false"),
            ("2024-02-29x", "yyyy-MM-dd", "true"),
            ("2024-02-30", "yyyy-MM-dd", "false"),
            ("2024-13-45", "yyyy-MM-dd", "false"),
            ("  2024-01-01", "yyyy-MM-dd", "true"),
            ("2024-01-01  ", "yyyy-MM-dd", "true"),
            ("2024-02-29", "yyyy-MM-dd", "true"),
            ("2024-01-01 24:00", "yyyy-MM-dd HH:mm", "false"),
            ("2024-01-01 0:5", "yyyy-MM-dd H:m", "true"),
        ] {
            let r = run(
                "pub.string:isDate",
                json!({"inString": text, "pattern": pattern}),
            )
            .unwrap();
            assert_eq!(ok(r), expected, "{text} with {pattern}");
        }
        assert!(run("pub.string:isDate", json!({"inString": "x"})).is_err());
        assert!(run(
            "pub.string:isDate",
            json!({"inString": "x", "pattern": "qqq"})
        )
        .is_err());

        let table = json!({"a": "1", "n": null});
        let r = run(
            "pub.string:lookupDictionary",
            json!({"hashtable": table, "key": "a"}),
        )
        .unwrap();
        assert_eq!(r["value"], "1");
        for key in ["A", "n", "zz"] {
            let r = run(
                "pub.string:lookupDictionary",
                json!({"hashtable": table, "key": key}),
            )
            .unwrap();
            assert!(r["value"].is_null(), "{key}");
        }
        assert!(run("pub.string:lookupDictionary", json!({"key": "a"})).is_err());

        let rows = json!([
            ["US", "United States"],
            ["DE", "Germany"],
            ["de", "Deutschland"]
        ]);
        let look = |extra: Value| {
            let mut pipe = json!({"lookupTable": rows, "key": "DE"});
            pipe.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            run("pub.string:lookupTable", pipe)
        };
        assert_eq!(look(json!({})).unwrap()["value"], "Germany");
        assert_eq!(look(json!({"key": "de"})).unwrap()["value"], "Deutschland");
        assert_eq!(
            look(json!({"key": "Us", "ignoreCase": "true"})).unwrap()["value"],
            "United States"
        );
        assert!(look(json!({"key": "FR"})).unwrap()["value"].is_null());
        assert_eq!(
            look(json!({"key": "Germany", "keyColumnIndex": "1", "valueColumnIndex": "0"}))
                .unwrap()["value"],
            "DE"
        );
        assert!(look(json!({"keyColumnIndex": "-1"})).is_err());
        assert!(run("pub.string:lookupTable", json!({"key": "a"})).is_err());
        #[cfg(not(feature = "regex"))]
        assert!(look(json!({"useRegex": "true"})).is_err());
    }

    #[cfg(feature = "regex")]
    #[test]
    fn lookup_table_with_regex() {
        let rows = json!([["A\\d+", "letter A"], ["[a-c]x", "abc"], ["zz", "z"]]);
        let look = |key: &str, ignore_case: &str| {
            run("pub.string:lookupTable", json!({"lookupTable": rows, "key": key, "useRegex": "true", "ignoreCase": ignore_case}))
                .unwrap()["value"]
                .clone()
        };
        assert_eq!(look("A42", "false"), "letter A");
        assert!(look("A42x", "false").is_null(), "the whole key must match");
        assert!(look("a42", "false").is_null());
        assert_eq!(look("a42", "true"), "letter A");
        assert_eq!(look("BX", "true"), "abc");
        assert!(
            look("Ad", "true").is_null(),
            "\\d must stay a digit class when lower-casing"
        );
    }

    #[test]
    fn int_math_uses_64_bits() {
        let r = run(
            "pub.math:addInts",
            json!({"num1": "4000000000", "num2": "3000000000"}),
        )
        .unwrap();
        assert_eq!(r["value"], "7000000000");
        assert!(run("pub.math:addInts", json!({"num1": "3.14", "num2": "1"})).is_err());
        assert!(run(
            "pub.math:addInts",
            json!({"num1": "9223372036854775807", "num2": "1"})
        )
        .is_err());
        let e = run("pub.math:divideInts", json!({"num1": "1", "num2": "0"})).unwrap_err();
        assert_eq!(e.message, "/ by zero");
    }

    #[test]
    fn object_math_promotes_like_java() {
        let v = |name: &str, a: Value, b: Value| {
            run(name, json!({"num1": a, "num2": b})).map(|r| r["value"].clone())
        };
        // Two integers stay integers (64-bit); text and JSON numbers behave the same.
        assert_eq!(v("pub.math:addObjects", json!("2"), json!(3)).unwrap(), "5");
        assert_eq!(
            v("pub.math:subtractObjects", json!("2"), json!("5")).unwrap(),
            "-3"
        );
        assert_eq!(
            v("pub.math:multiplyObjects", json!(4000000000i64), json!("3")).unwrap(),
            "12000000000"
        );
        assert_eq!(
            v("pub.math:divideObjects", json!("7"), json!("2")).unwrap(),
            "3"
        );
        // A Double on either side makes the result a Double.
        assert_eq!(
            v("pub.math:addObjects", json!("2"), json!("3.5")).unwrap(),
            "5.5"
        );
        assert_eq!(
            v("pub.math:addObjects", json!(1.5), json!(2)).unwrap(),
            "3.5"
        );
        assert_eq!(
            v("pub.math:divideObjects", json!("7"), json!("2.0")).unwrap(),
            "3.5"
        );
        assert_eq!(
            v("pub.math:multiplyObjects", json!("2.0"), json!("3")).unwrap(),
            "6.0"
        );
        assert_eq!(
            v("pub.math:addObjects", json!("1e2"), json!("1")).unwrap(),
            "101.0"
        );
        // Division by zero: an error for integers, Infinity for Doubles (as divideInts / divideFloats).
        let e = v("pub.math:divideObjects", json!("1"), json!("0")).unwrap_err();
        assert_eq!(e.message, "/ by zero");
        assert_eq!(
            v("pub.math:divideObjects", json!("1"), json!("0.0")).unwrap(),
            "Infinity"
        );
        // Overflow and bad operands are errors.
        assert!(v(
            "pub.math:addObjects",
            json!("9223372036854775807"),
            json!("1")
        )
        .is_err());
        assert!(v("pub.math:addObjects", json!("abc"), json!("1")).is_err());
        assert!(v("pub.math:addObjects", json!(""), json!("1")).is_err());
    }

    #[test]
    fn float_math_formats_like_java() {
        let r = run(
            "pub.math:multiplyFloats",
            json!({"num1": "200", "num2": "10"}),
        )
        .unwrap();
        assert_eq!(r["value"], "2000.0");
        let r = run("pub.math:divideFloats", json!({"num1": "1", "num2": "0"})).unwrap();
        assert_eq!(r["value"], "Infinity");
    }

    #[test]
    fn abs_max_min() {
        let r = run("pub.math:absoluteValue", json!({"num": "-5"})).unwrap();
        assert_eq!(r["positiveNumber"], "5");
        let r = run("pub.math:absoluteValue", json!({"num": "-2.5"})).unwrap();
        assert_eq!(r["positiveNumber"], "2.5");
        let r = run("pub.math:max", json!({"numList": ["3", "10", "7"]})).unwrap();
        assert_eq!(r["maxValue"], "10");
        let r = run("pub.math:min", json!({"numList": ["3", "10", "7"]})).unwrap();
        assert_eq!(r["minValue"], "3");
        assert!(run("pub.math:max", json!({"numList": []})).is_err());
    }

    #[test]
    fn list_services() {
        let r = run(
            "pub.list:appendToStringList",
            json!({"toList": ["a"], "fromList": ["b"], "fromItem": "c"}),
        )
        .unwrap();
        assert_eq!(r["toList"], json!(["a", "b", "c"]));
        let r = run("pub.list:sizeOfList", json!({"fromList": ["a", "b"]})).unwrap();
        assert_eq!(r["size"], "2");
    }

    #[test]
    fn flow_services() {
        let err = FlowError::service("boom");
        let mut pipe = json!({"message": "hello"});
        let mut logs = Vec::new();
        call(
            "pub.flow:getLastFailureCaught",
            &mut pipe,
            Some(&err),
            &mut logs,
        )
        .unwrap()
        .unwrap();
        assert_eq!(pipe["failureMessage"], "boom");
        assert_eq!(
            pipe["failureName"],
            "com.wm.app.b2b.server.ServiceException"
        );
        call("pub.flow:getLastError", &mut pipe, Some(&err), &mut logs)
            .unwrap()
            .unwrap();
        assert_eq!(pipe["lastError"]["error"], "boom");
        call("pub.flow:debugLog", &mut pipe, None, &mut logs)
            .unwrap()
            .unwrap();
        assert_eq!(logs, vec!["hello".to_string()]);
    }

    #[test]
    fn escaping_and_encoding_services() {
        let r = run("pub.string:URLEncode", json!({"inString": "a b&c"})).unwrap();
        assert_eq!(r["value"], "a+b%26c");
        let r = run("pub.string:URLDecode", json!({"inString": "a+b%26c"})).unwrap();
        assert_eq!(r["value"], "a b&c");
        let r = run("pub.string:HTMLEncode", json!({"inString": "<b>"})).unwrap();
        assert_eq!(r["value"], "&lt;b&gt;");
        let r = run("pub.string:HTMLDecode", json!({"inString": "&lt;b&gt;"})).unwrap();
        assert_eq!(r["value"], "<b>");
        let r = run("pub.string:isAlphanumeric", json!({"inString": "abc123"})).unwrap();
        assert_eq!(r["isAlphanumeric"], "true");
        let r = run("pub.string:isAlphanumeric", json!({"inString": "abc 123"})).unwrap();
        assert_eq!(r["isAlphanumeric"], "false");
        let r = run("pub.string:stringToBytes", json!({"string": "hi"})).unwrap();
        assert_eq!(r["bytes"], json!([104, 105]));
        let r = run("pub.string:base64Encode", json!({"bytes": r["bytes"]})).unwrap();
        assert_eq!(r["value"], "aGk=");
        let r = run("pub.string:base64Decode", json!({"string": "aGk="})).unwrap();
        assert_eq!(r["value"], "hi");
        let r = run("pub.string:bytesToString", json!({"bytes": [104, 105]})).unwrap();
        assert_eq!(r["string"], "hi");
    }

    #[test]
    fn formatting_services() {
        let r = run(
            "pub.string:messageFormat",
            json!({"pattern": "{0}-{1}", "argumentList": ["a", "b"]}),
        )
        .unwrap();
        assert_eq!(r["value"], "a-b");
        let r = run(
            "pub.string:numericFormat",
            json!({"num": "1234.5", "pattern": "#,##0.00"}),
        )
        .unwrap();
        assert_eq!(r["value"], "1,234.50");
        let r = run(
            "pub.string:substitutePipelineVariables",
            json!({"inString": "hi %name% 100\\%", "name": "Ann"}),
        )
        .unwrap();
        assert_eq!(r["value"], "hi Ann 100%");
        let r = run("pub.string:objectToString", json!({"object": {"a": 1}})).unwrap();
        assert_eq!(r["string"], "{\"a\":1}");
    }

    #[test]
    fn list_math_and_rounding() {
        let r = run("pub.math:addIntList", json!({"numList": ["1", "2", "3"]})).unwrap();
        assert_eq!(r["value"], "6");
        let r = run(
            "pub.math:multiplyIntList",
            json!({"numList": ["2", "3", "4"]}),
        )
        .unwrap();
        assert_eq!(r["value"], "24");
        let r = run("pub.math:addFloatList", json!({"numList": ["1.5", "2"]})).unwrap();
        assert_eq!(r["value"], "3.5");
        let r = run(
            "pub.math:multiplyFloatList",
            json!({"numList": ["1.5", "2"]}),
        )
        .unwrap();
        assert_eq!(r["value"], "3.0");
        assert!(run("pub.math:addIntList", json!({"numList": ["1.5"]})).is_err());
        let r = run(
            "pub.math:roundNumber",
            json!({"num": "2.675", "numberOfDigits": "2"}),
        )
        .unwrap();
        assert_eq!(r["roundedNumber"], "2.68");
        let r = run(
            "pub.math:roundNumber",
            json!({"num": "2.5", "roundingMode": "RoundHalfEven"}),
        )
        .unwrap();
        assert_eq!(r["roundedNumber"], "2");
        assert!(run(
            "pub.math:roundNumber",
            json!({"num": "1", "roundingMode": "Sideways"})
        )
        .is_err());
        let r = run(
            "pub.math:toNumber",
            json!({"num": "7.9", "convertAs": "java.lang.Integer"}),
        )
        .unwrap();
        assert_eq!(r["num"], "7");
        let r = run("pub.math:toNumber", json!({"num": "7"})).unwrap();
        assert_eq!(r["num"], "7.0");
        assert!(run(
            "pub.math:toNumber",
            json!({"num": "9999999999", "convertAs": "java.lang.Integer"})
        )
        .is_err());
        let r = run("pub.math:randomDouble", json!({})).unwrap();
        let n: f64 = r["number"].as_str().unwrap().parse().unwrap();
        assert!((0.0..1.0).contains(&n));
    }

    #[test]
    fn list_builders_and_uuid() {
        let r = run(
            "pub.list:addToList",
            json!({"toList": ["a"], "fromItem": "b", "fromList": ["c", null]}),
        )
        .unwrap();
        assert_eq!(r["toList"], json!(["a", "b", "c"]));
        let r = run(
            "pub.list:addToList",
            json!({"fromList": [null], "allowNulls": "true"}),
        )
        .unwrap();
        assert_eq!(r["toList"], json!([null]));
        assert!(run("pub.list:addToList", json!({})).is_err());
        let r = run(
            "pub.list:appendToDocumentList",
            json!({"toList": [{"a": 1}], "fromItem": {"a": 2}}),
        )
        .unwrap();
        assert_eq!(r["toList"], json!([{"a": 1}, {"a": 2}]));
        let r = run(
            "pub.list:stringListToDocumentList",
            json!({"fromList": ["x", "y"], "key": "k"}),
        )
        .unwrap();
        assert_eq!(r["toList"], json!([{"k": "x"}, {"k": "y"}]));
        let r = run("pub.list:listToArray", json!({"toList": ["a", "b"]})).unwrap();
        assert_eq!(r["array"], json!(["a", "b"]));
        assert!(run(
            "pub.list:listToArray",
            json!({"toList": ["a", 1], "stronglyType": "true"})
        )
        .is_err());
        let r = run("pub.utils:generateUUID", json!({})).unwrap();
        let u = r["UUID"].as_str().unwrap();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }

    #[test]
    fn vector_services() {
        // item is added before itemList, nulls are dropped unless addNulls is "true"
        let r = run(
            "pub.list:addItemToVector",
            json!({"vector": ["a"], "item": "b", "itemList": ["c", null]}),
        )
        .unwrap();
        assert_eq!(r["vector"], json!(["a", "b", "c"]));
        // without vector a new one is created
        let r = run(
            "pub.list:addItemToVector",
            json!({"itemList": [null], "addNulls": "true"}),
        )
        .unwrap();
        assert_eq!(r["vector"], json!([null]));
        let err = run("pub.list:addItemToVector", json!({})).unwrap_err();
        assert!(err.to_string().contains("item or itemList"), "{err}");
        let r = run("pub.list:vectorToArray", json!({"vector": ["a", "b"]})).unwrap();
        assert_eq!(r["array"], json!(["a", "b"]));
        assert!(run(
            "pub.list:vectorToArray",
            json!({"vector": ["a", 1], "stronglyType": "true"})
        )
        .is_err());
    }

    #[test]
    fn json_to_document_wraps_roots() {
        let r = run("pub.json:jsonToDocument", json!({"jsonData": "{\"a\":1}"})).unwrap();
        assert_eq!(r["document"], json!({"a": 1}));
        let r = run("pub.json:jsonToDocument", json!({"jsonData": "[1,2]"})).unwrap();
        assert_eq!(r["document"], json!({"$rootArray": [1, 2]}));
        let r = run("pub.json:jsonToDocument", json!({"jsonData": "\"x\""})).unwrap();
        assert_eq!(r["document"], json!({"$rootValue": "x"}));
        assert!(run("pub.json:jsonToDocument", json!({"jsonData": "{"})).is_err());
    }

    #[test]
    fn json_and_xml_services() {
        // XML to Node to Doc to JSON
        let xml_str = "<root><greeting>Hello WebAssembly</greeting></root>";
        let r1 = run("pub.xml:xmlStringToXMLNode", json!({"xmldata": xml_str})).unwrap();
        assert!(r1.get("node").is_some());

        let r2 = run("pub.xml:xmlNodeToDocument", json!({"node": r1["node"]})).unwrap();
        assert_eq!(r2["document"]["root"]["greeting"], "Hello WebAssembly");

        let r3 = run(
            "pub.json:documentToJSONString",
            json!({"document": r2["document"]}),
        )
        .unwrap();
        assert_eq!(
            r3["jsonString"],
            "{\"root\":{\"greeting\":\"Hello WebAssembly\"}}"
        );

        let r4 = run(
            "pub.json:jsonStringToDocument",
            json!({"jsonString": r3["jsonString"]}),
        )
        .unwrap();
        assert_eq!(r4["document"]["root"]["greeting"], "Hello WebAssembly");

        let r5 = run(
            "pub.xml:documentToXMLString",
            json!({"document": r4["document"], "addHeader": "false"}),
        )
        .unwrap();
        assert_eq!(
            r5["xmldata"],
            "<root><greeting>Hello WebAssembly</greeting></root>"
        );

        // Schema validation with jsonString
        let schema = "{\"type\": \"object\", \"required\": [\"name\"], \"properties\": {\"name\": {\"type\": \"string\"}, \"age\": {\"type\": \"integer\"}}}";
        let r_val = run(
            "pub.json.schema:validate",
            json!({
                "jsonString": "{\"name\": \"Alice\", \"age\": 30}",
                "schemaPath": schema
            }),
        )
        .unwrap();
        assert_eq!(r_val["isValid"], "true");
        assert_eq!(r_val["errors"], json!([]));

        // Schema validation with jsonDocument
        let r_val2 = run(
            "pub.json.schema:validate",
            json!({
                "jsonDocument": {"name": "Bob", "age": "thirty"},
                "conformsTo": schema
            }),
        )
        .unwrap();
        assert_eq!(r_val2["isValid"], "false");
        assert_eq!(r_val2["errors"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn get_xml_node_type() {
        let node = |xml: &str| {
            run("pub.xml:xmlStringToXMLNode", json!({"xmldata": xml})).unwrap()["node"].clone()
        };
        // plain root: only the local name
        let r = run("pub.xml:getXMLNodeType", json!({"rootNode": node("<a/>")})).unwrap();
        assert_eq!(r["rootLocalName"], "a");
        for k in ["systemID", "publicID", "rootNamespace", "rootNSPrefix"] {
            assert!(r.get(k).is_none(), "{k}");
        }
        // default namespace
        let n = node("<a xmlns=\"urn:x\"/>");
        let r = run("pub.xml:getXMLNodeType", json!({"rootNode": n})).unwrap();
        assert_eq!(r["rootNamespace"], "urn:x");
        assert!(r.get("rootNSPrefix").is_none());
        // prefixed namespace
        let n = node("<p:a xmlns:p=\"urn:p\" xmlns=\"urn:d\"/>");
        let r = run("pub.xml:getXMLNodeType", json!({"rootNode": n})).unwrap();
        assert_eq!(r["rootNamespace"], "urn:p");
        assert_eq!(r["rootNSPrefix"], "p");
        assert_eq!(r["rootLocalName"], "a");
        // DOCTYPE identifiers
        let n = node("<!DOCTYPE a SYSTEM \"a.dtd\"><a/>");
        let r = run("pub.xml:getXMLNodeType", json!({"rootNode": n})).unwrap();
        assert_eq!(r["systemID"], "a.dtd");
        assert!(r.get("publicID").is_none());
        let n = node("<!DOCTYPE a PUBLIC '-//X//EN' 'x.dtd' [<!ELEMENT a EMPTY>]><a/>");
        let r = run("pub.xml:getXMLNodeType", json!({"rootNode": n})).unwrap();
        assert_eq!(r["publicID"], "-//X//EN");
        assert_eq!(r["systemID"], "x.dtd");
        // the identifiers survive a trip through the node value
        let n = node("<!DOCTYPE a SYSTEM \"a.dtd\"><a/>");
        let back = xml::XmlElement::from_json_value(&n)
            .unwrap()
            .to_json_value();
        assert_eq!(back, n);
        assert!(run("pub.xml:getXMLNodeType", json!({"rootNode": "x"})).is_err());
    }

    #[test]
    fn string_to_stream() {
        let r = run("pub.io:stringToStream", json!({"string": "{\"a\":[1,2]}"})).unwrap();
        assert_eq!(r["inputStream"]["$type"], "inputStream");
        // a stream feeds the services that take one
        let r = run(
            "pub.json:jsonStreamToDocument",
            json!({"jsonStream": r["inputStream"]}),
        )
        .unwrap();
        assert_eq!(r["document"], json!({"a": [1, 2]}));
        // the encoding decides the bytes: "Ã©" is two bytes in UTF-8, one in ISO-8859-1
        let r = run(
            "pub.io:stringToStream",
            json!({"string": "\u{e9}", "encoding": "ISO-8859-1"}),
        )
        .unwrap();
        let r = run("pub.io:streamToBytes", json!({"stream": r["inputStream"]})).unwrap();
        assert_eq!(r["bytes"], json!([233]));
        assert!(run("pub.io:stringToStream", json!({})).is_err());
        assert!(run(
            "pub.io:stringToStream",
            json!({"string": "x", "encoding": "UTF-99"})
        )
        .is_err());
    }
    #[test]
    fn io_conversions() {
        // string -> stream -> bytes -> stream -> string round trip
        let r = run("pub.io:stringToStream", json!({"string": "h\u{e9}llo"})).unwrap();
        let r = run("pub.io:streamToBytes", json!({"stream": r["inputStream"]})).unwrap();
        assert_eq!(r["bytes"], json!([104, 195, 169, 108, 108, 111]));
        let r = run("pub.io:bytesToStream", json!({"bytes": r["bytes"]})).unwrap();
        let r = run("pub.io:streamToString", json!({"inputStream": r["stream"]})).unwrap();
        assert_eq!(r["string"], "h\u{e9}llo");
        // the encoding is used to decode
        let r = run("pub.io:bytesToStream", json!({"bytes": [233]})).unwrap();
        let r = run(
            "pub.io:streamToString",
            json!({"inputStream": r["stream"], "encoding": "ISO-8859-1"}),
        )
        .unwrap();
        assert_eq!(r["string"], "\u{e9}");
        // offset and length select a slice and are clamped, like ByteArrayInputStream
        let r = run(
            "pub.io:bytesToStream",
            json!({"bytes": [1, 2, 3, 4], "offset": "1", "length": "2"}),
        )
        .unwrap();
        let r = run("pub.io:streamToBytes", json!({"stream": r["stream"]})).unwrap();
        assert_eq!(r["bytes"], json!([2, 3]));
        let r = run(
            "pub.io:bytesToStream",
            json!({"bytes": [1, 2, 3, 4], "offset": "3", "length": "99"}),
        )
        .unwrap();
        let r = run("pub.io:streamToBytes", json!({"stream": r["stream"]})).unwrap();
        assert_eq!(r["bytes"], json!([4]));
        assert!(run("pub.io:bytesToStream", json!({})).is_err());
        assert!(run("pub.io:streamToBytes", json!({"stream": "plain text"})).is_err());
        assert!(run("pub.io:streamToString", json!({})).is_err());
    }

    #[test]
    fn io_readers_and_byte_arrays() {
        let r = run("pub.io:createByteArray", json!({"length": "3"})).unwrap();
        assert_eq!(r["bytes"], json!([0, 0, 0]));
        let r = run("pub.io:createByteArray", json!({"length": "0"})).unwrap();
        assert_eq!(r["bytes"], json!([]));
        assert!(run("pub.io:createByteArray", json!({})).is_err());
        assert!(run("pub.io:createByteArray", json!({"length": "-1"})).is_err());
        assert!(run("pub.io:createByteArray", json!({"length": "99999999"})).is_err());
        let r = run("pub.io:stringToReader", json!({"string": "abc"})).unwrap();
        let r = run("pub.io:readerToString", json!({"reader": r["reader"]})).unwrap();
        assert_eq!(r["string"], "abc");
        let r = run("pub.io:stringToStream", json!({"string": "xyz"})).unwrap();
        let r = run(
            "pub.io:streamToReader",
            json!({"inputStream": r["inputStream"]}),
        )
        .unwrap();
        let r = run("pub.io:readerToString", json!({"reader": r["reader"]})).unwrap();
        assert_eq!(r["string"], "xyz");
        assert!(run("pub.io:readerToString", json!({})).is_err());
        assert!(run("pub.io:stringToReader", json!({})).is_err());
    }

    #[test]
    fn io_streams_share_their_position_through_the_pipeline() {
        let r = run("pub.io:stringToStream", json!({"string": "qsaswdw"})).unwrap();
        let mut p = json!({"stream": r["inputStream"], "length": "3"});
        p["buffer"] =
            run("pub.io:createByteArray", json!({"length": "10"})).unwrap()["bytes"].clone();
        let p = run("pub.io:read", p).unwrap();
        assert_eq!(p["bytesRead"], "3");
        // a stream read to the end by streamToString is at its end for read too
        let r2 = run(
            "pub.io:streamToString",
            json!({"inputStream": r["inputStream"]}),
        )
        .unwrap();
        assert_eq!(r2["string"], "swdw");
        let r3 = run(
            "pub.io:streamToString",
            json!({"inputStream": r["inputStream"]}),
        )
        .unwrap();
        assert_eq!(r3["string"], "");
        let r4 = run("pub.io:markSupported", json!({"stream": r["inputStream"]})).unwrap();
        assert_eq!(r4["supported"], "true");
        let r5 = run(
            "pub.io:close",
            json!({"inputStream": r["inputStream"], "x": 1}),
        )
        .unwrap();
        assert_eq!(r5, json!({"x": 1}));
    }

    #[test]
    fn deep_clone() {
        let doc = json!({"a": [1, {"b": "c"}], "d": null});
        let r = run("pub.utils:deepClone", json!({"originalObject": doc})).unwrap();
        assert_eq!(r["clonedObject"], r["originalObject"]);
        assert!(run("pub.utils:deepClone", json!({})).is_err());
    }

    // Values from Integration Server 11.1 (flow Sandbox/testSecurityHashSalt, 2026-12-11): the salt
    // goes in front of the UTF-8 bytes of the input.
    #[test]
    fn hash_with_salt_puts_the_salt_first() {
        let hash = |algorithm: &str, salt: Value| {
            let r = run(
                "pub.security:generateHashValue",
                json!({"inputString": "abc", "hashAlgorithm": algorithm, "saltValue": salt}),
            )
            .unwrap();
            r["hashedValue"].as_str().unwrap().to_string()
        };
        let salt1 = json!([115, 97, 108, 116, 49]);
        assert_eq!(
            hash("SHA-256", salt1.clone()),
            "afeec3156451702de843cc95ee83e4ac70fb88d60a97a7ca674c2c0804cab4f2"
        );
        assert_eq!(hash("MD5", salt1), "df22f36d20f94016be24ae2e3dba463a");
        assert_eq!(
            hash("SHA-1", json!([115])),
            "681107964958a4fbe339d91956569ed7da1ecd1b"
        );
        // An empty salt is no salt.
        assert_eq!(
            hash("SHA-256", json!([])),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let err = run(
            "pub.security:generateHashValue",
            json!({"inputString": "abc", "saltValue": "AQID"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9730]"));
    }

    #[test]
    fn generate_salt_gives_16_bytes_and_status() {
        let r = run("pub.security:generateSalt", json!({})).unwrap();
        assert_eq!(r["saltValue"].as_array().unwrap().len(), 16);
        assert_eq!(r["status"], "success");
    }

    #[test]
    fn create_message_digest_returns_the_digest_bytes() {
        let digest = |input: Value| run("pub.security.util:createMessageDigest", input);
        let r = digest(json!({"algorithm": "SHA-256", "input": [97, 98, 99]})).unwrap();
        let hex: String = r["output"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| format!("{:02x}", b.as_i64().unwrap()))
            .collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Error texts and order from the server (see the comment at the service).
        let message = |input: Value| digest(input).unwrap_err().to_string();
        assert!(message(json!({"input": [97]})).contains("[ISS.0086.9077]"));
        assert!(message(json!({"algorithm": "", "input": [97]})).contains("[ISS.0086.9077]"));
        assert!(message(json!({"algorithm": "NOPE", "input": [97]})).contains("[ISS.0086.9078]"));
        assert!(message(json!({"algorithm": "SHA-256"})).contains("[ISS.0086.9383]"));
        assert!(
            message(json!({"algorithm": "SHA-256", "input": "abc"})).contains("[ISS.0086.9075]")
        );
        assert!(
            message(json!({"algorithm": "SHA-256", "inputAsStream": {"stream": 1}}))
                .contains("not supported")
        );
    }

    #[test]
    fn secure_string_lifecycle() {
        // create from string
        let mut p = json!({"string": "secret123"});
        dispatch(
            "pub.security.util:createSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(p["secureString"], "secret123");

        // convert to string
        p["returnAs"] = json!("String");
        dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(p["string"], "secret123");

        // convert to bytes
        p["returnAs"] = json!("bytes");
        dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(p["bytes"], json!([115, 101, 99, 114, 101, 116, 49, 50, 51]));

        // convert to chars
        p["returnAs"] = json!("chars");
        dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            p["chars"],
            json!(["s", "e", "c", "r", "e", "t", "1", "2", "3"])
        );

        // destroy
        dispatch(
            "pub.security.util:destroySecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(p.get("secureString").is_none());

        // create from bytes with encoding
        let mut p = json!({"bytes": [104, 101, 121], "encoding": "UTF-8"});
        dispatch(
            "pub.security.util:createSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(p["secureString"], "hey");

        // create from chars
        let mut p = json!({"chars": ["h", "i"]});
        dispatch(
            "pub.security.util:createSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(p["secureString"], "hi");

        // errors: none specified
        let mut p = json!({});
        let err = dispatch(
            "pub.security.util:createSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9248]"));

        // errors: multiple specified
        let mut p = json!({"string": "a", "bytes": [97]});
        let err = dispatch(
            "pub.security.util:createSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9248]"));

        // convert error: missing secureString
        let mut p = json!({"returnAs": "string"});
        let err = dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9249]"));

        // convert error: missing returnAs
        let mut p = json!({"secureString": "abc"});
        let err = dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9249]"));

        // convert error: invalid returnAs
        let mut p = json!({"secureString": "abc", "returnAs": "nope"});
        let err = dispatch(
            "pub.security.util:convertSecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9250]"));

        // destroy error: missing secureString
        let mut p = json!({});
        let err = dispatch(
            "pub.security.util:destroySecureString",
            &mut p,
            None,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9249]"));
    }
}
