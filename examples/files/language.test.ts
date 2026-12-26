import assert from 'node:assert/strict';
import { test } from 'node:test';
import { languageOf } from './language.ts';

test('a sentence is enough to tell the language', () => {
  for (const [language, ...texts] of [
    ['en', 'Meet at the bakery next door.', 'Please send the invoice.'],
    ['de', 'Bitte schließen Sie die Tür, wenn Sie gehen.', 'Der Termin ist am Montag', 'Rechnung Nr. 1042 für das Dach'],
    ['fr', 'La réunion est reportée à lundi, à la demande du client.', 'Merci de fermer la porte avant de partir.'],
    ['es', 'Por favor, cierre la puerta cuando salga.', 'No hemos recibido el pedido todavía.'],
    ['it', 'La riunione di lunedì è stata annullata per la pioggia.', 'Si prega di chiudere la porta quando si esce.'],
    ['pt', 'Por favor, feche a porta quando sair.', 'Ainda não recebemos a encomenda e o cliente está à espera.'],
    ['nl', 'De vergadering van maandag gaat niet door vanwege de regen.', 'Sluit de deur als je weggaat.'],
    ['sv', 'Mötet på måndag är inställt för att det regnar.'],
    ['da', 'Vi har ikke modtaget varerne, og kunden venter.'],
    ['pl', 'Spotkanie w poniedziałek nie odbędzie się, bo pada deszcz.'],
    ['ja', '会議は月曜日です。', 'Mia Novak: 部屋を暗くしてから、Projector の電源を入れてください。'], ['zh', '會議改到星期一。'], ['ko', '회의는 월요일입니다.'],
    ['ar', 'الاجتماع يوم الاثنين'], ['fa', 'لطفاً در را ببندید، گروه ما پنجشنبه می‌آید'], ['ur', 'میٹنگ پیر کو ہے، دروازہ بند کریں'], ['he', 'הפגישה ביום שני'],
    ['el', 'Η συνάντηση είναι τη Δευτέρα'], ['ru', 'Мы ещё не получили заказ, и это плохо.'], ['uk', 'Зустріч у понеділок, її перенесли'], ['th', 'การประชุมวันจันทร์'], ['hi', 'बैठक सोमवार को है'],
  ]) for (const text of texts) assert.equal(languageOf(text), language, text);
});

test('it says nothing when there is not enough to tell', () => {
  for (const text of ['', '12 34,50', 'G28 G21 M83 X60 Y60', 'Oak screws, 4 x 40\nSandpaper', 'R = 10 Ω ± 5 %', '{"nozzle":0.4}', 'maria@de.la.example C:\\de\\la\\las', 'Material;Preis;Menge']) assert.equal(languageOf(text), undefined, text);
});

test('no text takes long', () => {
  for (const text of ['a@', '/', 'x', 'の', 'ab ', ' ']) {
    const started = performance.now();
    languageOf(text.repeat(1_000_000));
    assert.ok(performance.now() - started < 500, text);
  }
});
