import { dictionary } from "../../shared/i18n.ts";

export const t = dictionary(
  {
    title: "Поиск торрентов",
    query: "Что найти",
    find: "Найти",
    nothing: "Ничего не нашлось",
    notSet: "Индексаторы не заданы. Укажите адреса Jackett или Prowlarr в настройках, на вкладке «Сервер».",
    failed: (number: number, why: string) => `Индексатор ${number}: ${why}`,
    noAnswer: "ответ не похож на Torznab",
    seeders: (count: number) => `Раздают: ${count}`,
    peers: (count: number) => `Качают: ${count}`,
    add: (title: string) => `Добавить: ${title}`,
    added: "Добавлено",
    shown: (count: number, all: number) => `Показаны ${count} из ${all}. Уточните запрос.`,
  },
  {
    title: "Search for torrents",
    query: "What to find",
    find: "Find",
    nothing: "Nothing found",
    notSet: "No indexers are set. Add the addresses of Jackett or Prowlarr in the settings, on the Server tab.",
    failed: (number: number, why: string) => `Indexer ${number}: ${why}`,
    noAnswer: "the answer is not Torznab",
    seeders: (count: number) => `Seeders: ${count}`,
    peers: (count: number) => `Leechers: ${count}`,
    add: (title: string) => `Add: ${title}`,
    added: "Added",
    shown: (count: number, all: number) => `Showing ${count} of ${all}. Narrow the search.`,
  },
);
