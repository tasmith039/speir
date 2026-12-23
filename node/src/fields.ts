export type FieldType = 'text' | 'keyword' | 'long' | 'integer' | 'short' | 'byte' | 'double' | 'float' | 'boolean' | 'date';

/** A field with settings, as in an Elasticsearch mapping. A plain type can be used wherever a field goes. */
export interface FieldSettings {
  type?: FieldType | 'object' | 'nested';
  /** For text: `standard` (default), `english`, `whitespace`, `keyword`, or one of your own. */
  analyzer?: string;
  search_analyzer?: string;
  /** For dates: how they're written, such as `yyyy-MM-dd`. */
  format?: string;
  /** False keeps the value without making it searchable. */
  index?: boolean;
  ignore_above?: number;
  position_increment_gap?: number;
  dynamic?: boolean | 'strict';
  /** The same value indexed another way: `{ type: 'text', fields: { raw: 'keyword' } }` adds `title.raw`. */
  fields?: Record<string, Field>;
  /** The fields inside an object. */
  properties?: Record<string, Field>;
}
export type Field = FieldType | FieldSettings;

interface Known { type: string; nested: boolean; copy: boolean }

/** What was declared for an index: the mapping to send, and what each field can be used for. */
export class Schema {
  readonly properties: Record<string, unknown>;
  readonly #index: string;
  readonly #known = new Map<string, Known>();

  constructor(index: string, fields: Record<string, Field | undefined>) {
    this.#index = index;
    this.properties = this.#expand(fields, '', false, false);
  }

  #expand(fields: Record<string, Field | undefined>, prefix: string, nested: boolean, copy: boolean): Record<string, unknown> {
    return Object.fromEntries(Object.entries(fields).filter(([, f]) => f !== undefined).map(([name, field]) => {
      const { fields: copies, properties, ...rest } = typeof field === 'string' ? { type: field } as FieldSettings : field!;
      const path = prefix + name;
      const type = rest.type ?? (properties ? 'object' : undefined);
      if (!type) throw new TypeError(`${this.#index}: the field "${path}" needs a type, or properties if it's an object`);
      const inside = nested || type === 'nested';
      this.#known.set(path, { type, nested: inside, copy });
      return [name, {
        ...rest, type,
        ...(properties && { properties: this.#expand(properties, `${path}.`, inside, false) }),
        ...(copies && { fields: this.#expand(copies, `${path}.`, inside, true) }),
      }];
    }));
  }

  /** The fields a text search covers when none are named. */
  textFields(): string[] {
    return [...this.#known].filter(([, f]) => f.type === 'text' && !f.nested && !f.copy).map(([path]) => path);
  }

  typeOf(path: string): string {
    const field = this.#known.get(path);
    if (!field) throw new TypeError(`${this.#index} has no field "${path}". It has ${[...this.#known.keys()].join(', ')}`);
    if (field.nested) throw new TypeError(`"${path}" is in a list of nested objects. Use \`filter\` with a nested query`);
    return field.type;
  }

  /** Check that a field can be compared as a whole value. Searching a text field that way would quietly find the wrong things. */
  whole(path: string, use: string): void {
    const type = this.typeOf(path);
    if (type === 'object') throw new TypeError(`Can't ${use} "${path}": it's an object. Use one of the fields inside it, like "${path}.name"`);
    if (type !== 'text') return;
    const copy = [...this.#known].find(([p, f]) => p.startsWith(`${path}.`) && f.copy && f.type === 'keyword')?.[0];
    throw new TypeError(`Can't ${use} "${path}": it's a text field, which is searched word by word. ` +
      (copy ? `Use "${copy}"` : `Declare it as { type: 'text', fields: { raw: 'keyword' } } and use "${path}.raw"`));
  }
}
