import { describe, expect, it } from 'vitest';

import { coverQuery } from './covers.svelte';

describe('adresse des jaquettes', () => {
  it('passe le nom et la version', () => {
    expect(coverQuery('Mon jeu & co', 2)).toBe('name=Mon%20jeu%20%26%20co&v=2');
  });
});
