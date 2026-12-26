// Which language a text is in, from its letters and its most common small words. It says nothing when it isn't sure, such
// as for a list of parts or a few numbers.

const words = (s: string) => new Set(s.split(' '));
/** Words that nearly every text of a language has. */
const COMMON = Object.entries({
  en: words('the and of to is are was were for with that this it you your we our not have has from they will be been can on at by or if as please what when where how before after there their who which would should i my'),
  de: words('der die das und ist nicht ein eine einen einem einer mit für von zu auf den dem des im sich auch wir sie ich ihre ihr wie bei nach aus vor wird werden sind haben hat kann oder noch bitte müssen vielen dank es war wenn über um'),
  fr: words('le la les des et est une un pas pour dans que qui avec sur vous nous votre notre il elle ne se ce cette au aux du mais par plus sont avez avant après merci bonjour été déjà être où ou je leur même'),
  es: words('el la los las y es una un que por para con del se no al su sus como más pero cuando está están hay ya muy también este esta fue son ha han lo sin sobre gracias hasta desde donde nuestro'),
  it: words('il lo la gli le di che è un una per con non del della dei delle nel nella sono si da al alla anche come più ma questo questa ha hanno dopo prima grazie quando dove molto ogni essere'),
  pt: words('o os as um uma de do da dos das que não é para com por em no na nos nas se mais mas como também está são foi ao à seu sua já muito quando obrigado você este esta isso até depois'),
  nl: words('de het een en van is niet dat die op te zijn met voor aan er maar om ook als bij naar uit wij we jullie hebben heeft wordt worden kan nog dit deze wat zo geen onze graag voordat'),
  sv: words('och det att är en ett som på av för med inte den har de om vi jag kan till från var men så när också eller ska blir vara efter innan tack mycket alla'),
  da: words('og det at er en et som på af for med ikke den har de om vi jeg kan til fra var men så når også eller skal bliver være efter tak meget alle hvor blev'),
  pl: words('i w na z do się nie to jest że o jak po co ale od za przez dla są tym może być tak już przed oraz lub który która czy będzie proszę dziękuję jego'),
});
/** Letters that only one of those has, or nearly. */
const LETTERS: [RegExp, string][] = [[/ß/g, 'de'], [/[ñ¿¡]/g, 'es'], [/[ãõ]/g, 'pt'], [/[ęąłśżźń]/g, 'pl'], [/[œêûî]/g, 'fr']];

/** Scripts, each with what tells its languages apart. The last one is for all others. */
const SCRIPTS: [RegExp, [RegExp, string][]][] = [
  [/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/gu, [[/[\p{Script=Hiragana}\p{Script=Katakana}]/u, 'ja'], [/./, 'zh']]],
  [/\p{Script=Hangul}/gu, [[/./, 'ko']]],
  [/\p{Script=Arabic}/gu, [[/[ٹڈڑںے]/, 'ur'], [/[پچژگک]/, 'fa'], [/./, 'ar']]],
  [/\p{Script=Hebrew}/gu, [[/./, 'he']]],
  [/\p{Script=Greek}/gu, [[/./, 'el']]],
  [/\p{Script=Cyrillic}/gu, [[/[їєґ]/i, 'uk'], [/[ыэё]/i, 'ru']]],
  [/\p{Script=Thai}/gu, [[/./, 'th']]],
  [/\p{Script=Devanagari}/gu, [[/./, 'hi']]],
];

/** The ones it knows, as in `lang="de"` of a web page. */
export const LANGUAGES = [...COMMON.map(([language]) => language), ...SCRIPTS.flatMap(([, of]) => of.map(([, language]) => language))];

export function languageOf(text: string): string | undefined {
  const some = text.slice(0, 20_000).normalize('NFC'); // More of it doesn't make it surer.
  const letters = some.match(/\p{L}/gu)?.length ?? 0;
  for (const [script, languages] of SCRIPTS) {
    // A symbol like Ω, or a name, doesn't make it Greek. And a Japanese or Arabic text can have many names in Latin letters.
    const found = some.match(script) ?? [];
    if (found.length >= 4 && found.length > letters / 3) return languages.find(([sign]) => sign.test(found.join('')))?.[1];
  }

  const all = some.toLowerCase().split(/\s+/).filter((word) => !/[@/\\]/.test(word)).flatMap((word) => word.match(/\p{L}+/gu) ?? []); // Not the "de" in an address.
  const scores = COMMON.map(([language, common]) => {
    const found = all.filter((word) => common.has(word));
    return { language, different: new Set(found).size, score: found.length + LETTERS.filter(([, of]) => of === language).reduce((sum, [letter]) => sum + Math.min(3, some.toLowerCase().match(letter)?.length ?? 0), 0) };
  }).sort((a, b) => b.score - a.score);
  const [best, next] = scores as [typeof scores[0], typeof scores[0]];
  return best.different >= 2 && best.score >= all.length / 12 && best.score > next.score * 1.25 ? best.language : undefined;
}
